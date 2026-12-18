//! Checks native packet admission, effect acknowledgments, and authenticated parity.

#![cfg(feature = "packet_pipeline_bench")]

#[allow(
    dead_code,
    reason = "The benchmark uses the remaining signed fixtures."
)]
#[path = "../benches/packet_pipeline_support/fixtures.rs"]
mod fixtures;

#[path = "../benches/packet_pipeline_support/checks.rs"]
mod checks;

#[allow(dead_code, reason = "The bench entry point writes standalone reports.")]
#[path = "../benches/packet_pipeline_support/results.rs"]
mod results;

#[allow(
    dead_code,
    reason = "The bench entry point runs optional cases and multiple trials."
)]
#[path = "../benches/packet_pipeline_support/workload.rs"]
mod workload;

use std::{
    sync::{Arc, atomic::AtomicU64},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use bytes::Bytes;
use fixtures::{Fixture, transaction_packet};
use k256::ecdsa::SigningKey;
use rlp::Rlp;
use rustaxa_config::SigningIdentity;
use rustaxa_consensus::network::service::NetworkStatusPacketBuildRequest;
use rustaxa_execution::{
    ProductionApplication,
    production_owner::{
        ProductionNodeKeys,
        socket_host::{
            NetworkObservation, ProductionNetworkHost, ProductionNetworkObservers,
            ProductionNetworkSettings,
            benchmark::{BenchmarkAdmission, BenchmarkSink, Pipeline, SinkPacket},
        },
    },
};
use rustaxa_network::{
    host::{HostConfig, HostEvent, PressureConfig, SocketHost, SocketSettings},
    packet::PacketType,
    peers::PeerRef,
    telemetry::PacketCollector,
};
use rustaxa_types::{ethereum::NodeId, keccak256};
use zeroize::Zeroizing;

const GROUPS: usize = 32;
const MEMBERS: usize = 8;
const WAIT: Duration = Duration::from_secs(20);

fn identity(key: u8) -> NodeId {
    let key = SigningKey::from_slice(&[key; 32]).unwrap();
    let point = key.verifying_key().to_sec1_point(false);
    NodeId::new(point.as_bytes()[1..].try_into().unwrap())
}

struct Traffic {
    transactions: Vec<Vec<u8>>,
    vote: Vec<u8>,
    dag: Vec<u8>,
    block: Vec<u8>,
}

impl Traffic {
    fn new(fixture: &Fixture) -> Result<Self> {
        let vote = fixture.vote(1)?.packet;
        let dag = fixture.dag(1_700_000_000)?;
        Ok(Self {
            transactions: (0..(GROUPS * MEMBERS) as u64)
                .map(|nonce| fixture.transaction(nonce))
                .collect::<Result<_>>()?,
            vote,
            dag: dag.packet,
            block: dag.block_rlp,
        })
    }

    fn send(&self, mut send: impl FnMut(PacketType, &[u8]) -> Result<()>) -> Result<()> {
        for batch in self.transactions.as_chunks::<MEMBERS>().0 {
            let packet = transaction_packet(batch, &[]);
            send(PacketType::TransactionPacket, &packet)?;
            send(PacketType::VotePacket, &self.vote)?;
            send(PacketType::DagBlockPacket, &self.dag)?;
            send(PacketType::TransactionPacket, &packet)?;
        }
        Ok(())
    }
}

#[derive(Default, Debug, PartialEq, Eq)]
struct Delivery {
    transactions: Vec<Vec<u8>>,
    vote: usize,
    dag: usize,
}

impl Delivery {
    fn accept(&mut self, input: &Traffic, kind: PacketType, payload: &[u8]) -> Result<()> {
        match kind {
            PacketType::VotePacket => {
                ensure!(payload == input.vote, "changed canonical vote");
                self.vote += 1;
            }
            PacketType::DagBlockPacket => {
                ensure!(payload == input.dag, "changed canonical DAG block");
                self.dag += 1;
            }
            PacketType::TransactionPacket => {
                let packet = Rlp::new(payload);
                let signed = packet.at(0)?;
                let members = (0..signed.item_count()?)
                    .map(|index| signed.at(index).map(|item| item.as_raw().to_vec()))
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                ensure!(
                    transaction_packet(&members, &[]) == payload,
                    "changed transaction packet encoding"
                );
                self.transactions.extend(members);
            }
            _ => {}
        }
        Ok(())
    }

    fn complete(&self, input: &Traffic) -> bool {
        self.vote == 1 && self.dag == 1 && self.transactions.len() == input.transactions.len()
    }

    fn verify(&self, input: &Traffic) -> Result<()> {
        ensure!(self.complete(input), "incorrect unique packet delivery");
        ensure!(
            self.transactions == input.transactions,
            "transaction order or bytes changed"
        );
        Ok(())
    }
}

fn memory_smoke(fixture: &Fixture, root: &std::path::Path, input: &Traffic) -> Result<Delivery> {
    let application = fixture.open(root)?;
    let sink = BenchmarkSink::new(true);
    let collector = Arc::new(PacketCollector::default());
    let driver = Pipeline::start(
        &application,
        sink.clone(),
        Some(collector.clone()),
        Duration::from_secs(600),
    )?;
    let source = driver.add_peer(identity(2))?;
    let peer = driver.add_peer(identity(3))?;
    let floor = driver.barrier(false)?;
    sink.reset();
    input.send(|kind, payload| {
        ensure!(
            matches!(
                source.submit(kind, Bytes::copy_from_slice(payload)),
                BenchmarkAdmission::Queued
            ),
            "socket-free input rejected"
        );
        Ok(())
    })?;
    let admission = driver.barrier(false)?;
    assert_eq!(admission.dispatched - floor.dispatched, (GROUPS * 4) as u64);
    assert_eq!(admission.dispatch_errors - floor.dispatch_errors, 0);
    assert_eq!((admission.queued, admission.outstanding_bytes), (0, 0));
    assert_eq!(admission.gossip_passes, floor.gossip_passes);
    assert_eq!(sink.snapshot().total.accepted, 2);
    let delivered = driver.barrier(true)?;
    assert_eq!(delivered.gossip_passes, admission.gossip_passes + 1);
    assert!(delivered.at >= admission.at);

    let mut observed_transactions = Vec::new();
    let mut observed_blocks = 0;
    for observation in driver.take_observations()? {
        match observation {
            NetworkObservation::Transaction(hash) => observed_transactions.push(hash),
            NetworkObservation::Dag(bytes) => {
                ensure!(bytes == input.block, "unexpected stored DAG block");
                observed_blocks += 1;
            }
        }
    }
    ensure!(
        observed_transactions
            == input
                .transactions
                .iter()
                .map(|item| keccak256(item).0)
                .collect::<Vec<_>>(),
        "unexpected transaction observations"
    );
    assert_eq!(observed_blocks, 1);
    check_outcomes(&collector, false);

    let output = sink.snapshot();
    assert_eq!(output.total.failed, 0);
    let mut delivery = Delivery::default();
    for SinkPacket {
        peer: destination,
        kind,
        payload,
        ..
    } in output.packets.context("exact packets missing")?
    {
        assert_eq!(destination, *peer.peer());
        delivery.accept(input, kind, &payload)?;
    }
    delivery.verify(input)?;
    driver.stop();
    Ok(delivery)
}

#[test]
fn detects_silent_duplicate_drop_at_unchanged_dispatch_count() -> Result<()> {
    let kind = PacketType::DagBlockPacket.into();
    checks::check_terminal_counts(kind, 2, 1, 1, 2, 1, 1)?;
    assert!(checks::check_terminal_counts(kind, 2, 2, 0, 2, 1, 1).is_err());
    checks::check_member_counts((8, 8, 0), 8, 16, 0, false)?;
    assert!(checks::check_member_counts((8, 0, 0), 8, 16, 0, false).is_err());
    Ok(())
}

#[test]
fn stalled_scheduler_cannot_leave_producer_waiting() -> Result<()> {
    let claimed = AtomicU64::new(1);
    let stall = Duration::from_millis(1);
    let error = checks::claim_slot(&claimed, 1, || 0, stall).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("scheduler stalled at 0 completions")
    );
    checks::claim_slot(&claimed, 1, || 1, stall)?;
    Ok(())
}

#[test]
fn fresh_members_complete_and_gossip_across_writes() -> Result<()> {
    let options =
        workload::Options::parse("--case fresh --exact".split_whitespace().map(str::to_owned))?
            .context("fresh options")?;
    let row = workload::run(&options, 1)?;
    let cohort = &row["measured_admission_cohort"];
    assert_eq!(cohort["new_transaction_members"], 5_376);
    assert_eq!(cohort["offered_transaction_members"], 5_376);
    assert_eq!(
        row["useful_work"]["fresh_fixture_warmup_members_observed"],
        64
    );
    assert_eq!(
        row["useful_work"]["acknowledged_transaction_members_at_sinks"],
        5_440
    );
    assert_eq!(row["completion"]["gossip_passes"], 11);
    Ok(())
}

#[test]
fn packet_pipeline_smoke() -> Result<()> {
    let storage = tempfile::tempdir()?;
    let fixture = Fixture::new(storage.path())?;
    let input = Traffic::new(&fixture)?;
    memory_smoke(&fixture, &storage.path().join("memory"), &input)?;
    Ok(())
}

#[test]
fn failed_gossip_write_retries_after_reconnection() -> Result<()> {
    let storage = tempfile::tempdir()?;
    let fixture = Fixture::new(storage.path())?;
    let application = fixture.open(&storage.path().join("memory"))?;
    let sink = BenchmarkSink::new(true);
    let driver = Pipeline::start(&application, sink.clone(), None, Duration::from_secs(600))?;
    let source = driver.add_peer(identity(2))?;
    let receiver = driver.add_peer(identity(3))?;
    sink.reset();

    let transaction = fixture.transaction(0)?;
    let hash = keccak256(&transaction).0;
    let packet = transaction_packet(&[transaction], &[]);
    assert!(matches!(
        source.submit(PacketType::TransactionPacket, Bytes::from(packet.clone())),
        BenchmarkAdmission::Queued
    ));
    driver.barrier(false)?;
    assert!(driver.peer_knows_transaction(source.peer(), hash)?);
    assert!(!driver.peer_knows_transaction(receiver.peer(), hash)?);

    sink.fail_next(receiver.peer().clone(), PacketType::TransactionPacket);
    assert!(driver.barrier(true).is_err());
    assert!(!driver.peer_knows_transaction(receiver.peer(), hash)?);
    assert_eq!(sink.snapshot().total.failed, 1);
    let retry_receiver = driver.add_peer(identity(3))?;
    assert_ne!(retry_receiver.peer(), receiver.peer());
    sink.reset();
    driver.barrier(true)?;
    assert!(driver.peer_knows_transaction(retry_receiver.peer(), hash)?);
    let snapshot = sink.snapshot();
    assert_eq!(snapshot.total.failed, 0);
    let retry = snapshot
        .packets
        .context("missing exact packet capture")?
        .into_iter()
        .filter(|packet| {
            packet.peer == *retry_receiver.peer() && packet.kind == PacketType::TransactionPacket
        })
        .collect::<Vec<_>>();
    assert_eq!(retry.len(), 1);
    assert_eq!(retry[0].payload, packet);
    driver.stop();
    Ok(())
}

#[test]
#[ignore = "Authenticated TCP parity control for the socket-free smoke fixture."]
fn packet_pipeline_socket_parity() -> Result<()> {
    let storage = tempfile::tempdir()?;
    let fixture = Fixture::new(storage.path())?;
    let input = Traffic::new(&fixture)?;
    let expected = memory_smoke(&fixture, &storage.path().join("memory"), &input)?;
    let actual = loopback(&fixture, &storage.path().join("loopback"), &input)?;
    ensure!(
        actual == expected,
        "socket and memory transports delivered different objects"
    );
    Ok(())
}

fn check_outcomes(collector: &PacketCollector, socket: bool) {
    for (kind, accepted, duplicates) in [
        ("VotePacket", 1, GROUPS - 1),
        ("DagBlockPacket", 1, GROUPS - 1),
        ("TransactionPacket", GROUPS * 2, 0),
    ] {
        let snapshot = collector.snapshot();
        let row = snapshot
            .rows
            .iter()
            .find(|row| row.version == 6 && row.kind == kind)
            .unwrap();
        assert_eq!(
            row.outcomes.get("domain_accepted").copied().unwrap_or(0),
            accepted as u64
        );
        assert_eq!(
            row.outcomes.get("domain_duplicate").copied().unwrap_or(0),
            duplicates as u64
        );
        assert_eq!(row.admitted, (accepted + duplicates) as u64);
        if socket {
            assert!(row.outbound > 0, "missing {kind} socket writes");
            if kind != "TransactionPacket" {
                assert_eq!(row.outbound, 1, "unexpected {kind} socket writes");
            }
        } else {
            assert_eq!(row.outbound, 0, "memory output counted as socket writes");
        }
    }
}

fn loopback(fixture: &Fixture, root: &std::path::Path, input: &Traffic) -> Result<Delivery> {
    let app: ProductionApplication = fixture.open(root)?;
    let collector = Arc::new(PacketCollector::default());
    let public = identity(1).0.0;
    let keys = ProductionNodeKeys::bind(
        &[SigningIdentity {
            wallet_index: 0,
            address: keccak256(&public).as_bytes()[12..].try_into()?,
            node_public_key: public,
            vrf_public_key: [0; 32],
        }],
        vec![Zeroizing::new([1; 32])],
    )?;
    let host = ProductionNetworkHost::start_with_keys_and_observers(
        &app,
        ProductionNetworkSettings {
            socket: SocketSettings {
                listen: "127.0.0.1:0".parse()?,
                max_peers: 4,
            },
            transaction_interval: Duration::from_millis(250),
            peer_blacklist_timeout: Duration::ZERO,
            disable_peer_blacklist: true,
            transaction_cache_size: 16_384,
            chain_id: 843,
            wallet_secrets: Vec::new(),
            vote_accepting_periods: 1,
            vote_accepting_rounds: 5,
            vote_accepting_steps: 0,
            sync_level_size: 25,
            pressure: PressureConfig::default(),
            discovery: None,
            public_observations: true,
            metrics_enabled: false,
        },
        Arc::new(keys),
        ProductionNetworkObservers {
            packets: Some(collector.clone()),
            dag: None,
        },
    )?;
    let status = app
        .network_client()
        .build_status_packet(NetworkStatusPacketBuildRequest {
            initial: true,
            local_pbft_chain_size: 0,
            local_pbft_round: 1,
            local_dag_level: 0,
        })?
        .packet_rlp;
    let (mut source, peer) = connect(&host, 2, &status)?;
    let (mut sink, _) = connect(&host, 3, &status)?;
    let start = Instant::now();
    while host.ready_peers() != 2 {
        ensure!(start.elapsed() < WAIT, "TCP peers did not complete Status");
        thread::sleep(Duration::from_millis(1));
    }
    input.send(|kind, payload| source.send(&peer, kind, payload))?;
    let mut delivery = Delivery::default();
    let start = Instant::now();
    while !delivery.complete(input) {
        ensure!(
            start.elapsed() < WAIT,
            "TCP parity delivery did not complete"
        );
        if let Some(HostEvent::Packet(packet)) = sink.poll()? {
            packet
                .dispatch(
                    |_| true,
                    |source, payload| delivery.accept(input, source.packet_type, payload),
                )?
                .context("TCP parity packet did not dispatch")??;
        }
    }
    delivery.verify(input)?;
    let start = Instant::now();
    loop {
        let snapshot = collector.snapshot();
        let terminal: u64 = snapshot
            .rows
            .iter()
            .filter(|row| {
                row.version == 6
                    && matches!(
                        row.kind,
                        "VotePacket" | "DagBlockPacket" | "TransactionPacket"
                    )
            })
            .map(|row| {
                row.outcomes.get("domain_accepted").copied().unwrap_or(0)
                    + row.outcomes.get("domain_duplicate").copied().unwrap_or(0)
            })
            .sum();
        if terminal >= (GROUPS * 4) as u64 {
            assert_eq!(terminal, (GROUPS * 4) as u64);
            break;
        }
        ensure!(
            start.elapsed() < WAIT,
            "TCP parity did not account for all inputs"
        );
        thread::sleep(Duration::from_millis(1));
    }
    check_outcomes(&collector, true);
    host.stop_and_join();
    Ok(delivery)
}

fn connect(host: &ProductionNetworkHost, key: u8, status: &[u8]) -> Result<(SocketHost, PeerRef)> {
    let mut peer = SocketHost::bind(socket_config(key)?)?;
    ensure!(
        peer.dial(identity(1), host.address())?,
        "loopback dial refused"
    );
    let start = Instant::now();
    loop {
        ensure!(start.elapsed() < WAIT, "loopback handshake timed out");
        if let Some(HostEvent::Open(session, _)) = peer.poll()? {
            peer.mark_ready(&session)?;
            peer.send(&session, PacketType::StatusPacket, status)?;
            return Ok((peer, session));
        }
    }
}

fn socket_config(key: u8) -> Result<HostConfig> {
    Ok(HostConfig {
        listen: "127.0.0.1:0".parse()?,
        secret: [key; 32],
        max_peers: 4,
    })
}

#[test]
fn packet_pipeline_checks_distinct_votes_and_replays_from_a_second_peer() -> anyhow::Result<()> {
    for name in ["vote-fresh", "vote-repeated"] {
        let options = workload::Options::parse(
            ["--case", name, "--groups", "4", "--sinks", "2"]
                .into_iter()
                .map(str::to_owned),
        )?
        .expect("vote profile");
        let row = workload::run(&options, 1)?;
        assert_eq!(row["useful_work"]["new_votes"], 4);
        assert_eq!(row["useful_work"]["acknowledged_vote_receipts"], 8);
        if name == "vote-repeated" {
            assert_eq!(row["useful_work"]["second_source_duplicates"], 4);
        }
    }
    Ok(())
}
