//! Measures vote delivery when a native PBFT sync response stalls on TCP.

#![cfg(all(feature = "packet_pipeline_bench", target_os = "linux"))]

#[allow(
    dead_code,
    reason = "The benchmark uses the remaining signed fixtures."
)]
#[path = "../benches/packet_pipeline_support/fixtures.rs"]
mod fixtures;

#[path = "packet_pipeline_slow_peer/peer.rs"]
mod peer;

#[path = "packet_pipeline_slow_peer/behavior.rs"]
mod behavior;

#[path = "packet_pipeline_slow_peer/saturation.rs"]
mod saturation;

use std::{
    collections::{BTreeMap, HashSet},
    env,
    fs::File,
    io::{self, BufWriter, Write},
    path::Path,
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use ethereum_types::{H160, H256, U256};
use fixtures::{Fixture, VoteFixture};
use k256::ecdsa::{SigningKey, signature::hazmat::PrehashSigner};
use peer::{Endpoint, READ_PAUSE, SyncReceipt, node_id, run_group, test_node_keys, wait_for_peers};
use rlp::{Rlp, RlpStream};
use rustaxa_consensus::network::service::NetworkStatusPacketBuildRequest;
use rustaxa_execution::production_owner::socket_host::{
    ProductionNetworkHost, ProductionNetworkObservers, ProductionNetworkSettings,
    slow_peer_benchmark::{WriteSample, WriteTrace},
};
use rustaxa_network::{
    host::{PressureConfig, SocketSettings},
    packet::PacketType,
    telemetry::PacketCollector,
    transport::TarcapVersion,
};
use rustaxa_types::{codec::rlp::period::encode_period_data, ethereum::NodeId, keccak256};

const WAIT: Duration = Duration::from_secs(10);
const CHAIN_ID: u64 = 843;

#[test]
fn packet_pipeline_slow_peer_smoke() -> Result<()> {
    compare(2, 2)
}

#[test]
#[ignore = "Release measurement with 1,024 vote receipts in each reader condition."]
fn packet_pipeline_slow_peer_release() -> Result<()> {
    compare(32, 32)
}

fn compare(groups: usize, votes_per_group: usize) -> Result<()> {
    let root = tempfile::tempdir()?;
    let fixture = Fixture::with_votes(&root.path().join("inputs"), 0, 0, 1)?;
    let votes = (1..=(groups * votes_per_group) as u64)
        .map(|round| Fixture::validator_vote(0, round))
        .collect::<Result<Vec<_>>>()?;
    ensure!(
        votes
            .iter()
            .map(|vote| vote.hash)
            .collect::<HashSet<_>>()
            .len()
            == votes.len(),
        "Vote fixtures are not distinct"
    );
    let period = sync_period(&fixture)?;
    let mut payload = RlpStream::new_list(3);
    payload.append(&true).append_raw(&period, 1).append(&0u8);
    let payload = payload.out();
    let sync_hash = keccak256(&payload);
    let mut fixture_bytes = sync_hash.0.to_vec();
    for vote in &votes {
        fixture_bytes.extend_from_slice(&vote.hash.0);
    }
    let fixture_hash = keccak256(&fixture_bytes);

    let slow_first = env::var("RUSTAXA_SLOW_PEER_FIRST").is_ok_and(|first| first == "slow");
    let mut p99 = [0; 2];
    for slow in [slow_first, !slow_first] {
        let name = if slow { "slow" } else { "healthy" };
        let arm_root = root.path().join(name);
        let report = run_arm(
            &fixture,
            &arm_root,
            &period,
            &payload,
            &votes,
            votes_per_group,
            slow,
        )
        .with_context(|| format!("{name} reader"))?;
        p99[usize::from(slow)] = report.print(name, votes.len(), payload.len());
        if let Some(directory) = env::var_os("RUSTAXA_SLOW_PEER_RESULTS_DIR") {
            report.write_csv(
                &Path::new(&directory).join(format!("{name}.csv")),
                fixture_hash,
                sync_hash,
            )?;
        }
    }
    let excess = p99[1] as i128 - p99[0] as i128;
    println!("excess_vote_delivery_p99_ns={excess}");
    Ok(())
}

fn sync_period(fixture: &Fixture) -> Result<Vec<u8>> {
    sync_period_with_transactions(fixture, 128, 128)
}

fn sync_period_with_transactions(fixture: &Fixture, count: u64, varied: u64) -> Result<Vec<u8>> {
    let (packet, _) = fixture.sync_response(H256::zero())?;
    let small_period = Rlp::new(&packet).at(1)?;
    let block = small_period.at(0)?;

    // Varied signed transaction data keeps the sync frame large after compression.
    let key = SigningKey::from_slice(&[0x77; 32])?;
    let mut data = vec![0; 64 * 1024];
    let mut seed = 0x3b5a48b2a1a1eeb7u64;
    let transactions = (0..count)
        .map(|nonce| {
            if nonce < varied {
                for word in data.as_chunks_mut::<8>().0 {
                    seed ^= seed << 13;
                    seed ^= seed >> 7;
                    seed ^= seed << 17;
                    *word = seed.to_le_bytes();
                }
            } else if nonce == varied {
                data.fill(0);
            }
            sign_sync_transaction(&key, nonce, &data)
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(encode_period_data(
        block.as_raw(),
        &[],
        &[],
        transactions.iter().map(Vec::as_slice),
    ))
}

fn sign_sync_transaction(key: &SigningKey, nonce: u64, data: &[u8]) -> Result<Vec<u8>> {
    let fields = |stream: &mut RlpStream| {
        stream
            .append(&nonce)
            .append(&1_000_000_000u64)
            .append(&(21_000 + data.len() as u64 * 16))
            .append(&H160::repeat_byte(0x79))
            .append(&0u8)
            .append(&data);
    };
    let mut unsigned = RlpStream::new_list(9);
    fields(&mut unsigned);
    unsigned.append(&CHAIN_ID).append(&0u8).append(&0u8);
    let (signature, recovery) = key.sign_prehash(keccak256(&unsigned.out()).as_bytes())?;
    let signature = signature.to_bytes();
    let mut signed = RlpStream::new_list(9);
    fields(&mut signed);
    signed
        .append(&(CHAIN_ID * 2 + 35 + u64::from(recovery.to_byte())))
        .append(&U256::from_big_endian(&signature[..32]))
        .append(&U256::from_big_endian(&signature[32..]));
    Ok(signed.out().to_vec())
}

struct Timings {
    offer: Instant,
    receipt: Instant,
    sample: WriteSample,
}

impl Timings {
    fn verify(&self) -> Result<()> {
        let write = &self.sample.write;
        ensure!(write.succeeded, "Socket write failed");
        ensure!(
            self.offer <= write.start.started
                && write.start.started <= write.completed
                && write.start.started <= self.receipt
                && write.completed <= self.sample.acknowledged,
            "Write timestamps are out of order"
        );
        Ok(())
    }
}

struct Group {
    sync: Timings,
    pending: Instant,
    read_start: Instant,
    votes: Vec<Timings>,
}

struct Report {
    groups: Vec<Group>,
    clock: Instant,
    elapsed: Duration,
    cpu: Duration,
}

impl Report {
    fn print(&self, name: &str, count: usize, sync_bytes: usize) -> u128 {
        let mut delivery = self
            .groups
            .iter()
            .flat_map(|group| {
                group
                    .votes
                    .iter()
                    .map(|vote| (vote.receipt - vote.offer).as_nanos())
            })
            .collect::<Vec<_>>();
        delivery.sort_unstable();
        let p = |percent: usize| delivery[(delivery.len() * percent).div_ceil(100) - 1];
        let sync_write_ns = self
            .groups
            .iter()
            .map(|group| {
                (group.sync.sample.write.completed - group.sync.sample.write.start.started)
                    .as_nanos()
            })
            .collect::<Vec<_>>();
        println!(
            "reader={name} votes={count} groups={} sync_bytes={} vote_delivery_p50_ns={} vote_delivery_p99_ns={} max_vote_ns={} min_sync_write_ns={} max_sync_write_ns={} cpu_ns={} elapsed_ns={}",
            self.groups.len(),
            self.groups.len() * sync_bytes,
            p(50),
            p(99),
            p(100),
            sync_write_ns.iter().min().unwrap(),
            sync_write_ns.iter().max().unwrap(),
            self.cpu.as_nanos(),
            self.elapsed.as_nanos(),
        );
        p(99)
    }

    fn write_csv(&self, path: &Path, fixture_hash: H256, sync_hash: H256) -> Result<()> {
        let mut file = BufWriter::new(File::create_new(path)?);
        writeln!(
            file,
            "group,kind,index,fixture_hash,packet_hash,source_id,effect_id,payload_bytes,pending_ns,read_start_ns,offer_ns,write_start_ns,write_complete_ns,sink_receipt_ns,ack_ns"
        )?;
        for (index, group) in self.groups.iter().enumerate() {
            for (member, timing) in std::iter::once(&group.sync).chain(&group.votes).enumerate() {
                let write = &timing.sample.write;
                let (kind, packet_hash) = if member == 0 {
                    ("sync", sync_hash)
                } else {
                    ("vote", H256(write.start.object_hash))
                };
                let ns = |instant: Instant| (instant - self.clock).as_nanos();
                writeln!(
                    file,
                    "{index},{kind},{member},{fixture_hash:#x},{packet_hash:#x},{},{},{},{},{},{},{},{},{},{}",
                    write.start.source_id,
                    write.start.effect_id,
                    write.start.bytes,
                    ns(group.pending),
                    ns(group.read_start),
                    ns(timing.offer),
                    ns(write.start.started),
                    ns(write.completed),
                    ns(timing.receipt),
                    ns(timing.sample.acknowledged),
                )?;
            }
        }
        file.flush()?;
        Ok(())
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "The inputs name the matched reader controls."
)]
fn run_arm(
    fixture: &Fixture,
    root: &Path,
    period: &[u8],
    payload: &[u8],
    votes: &[VoteFixture],
    votes_per_group: usize,
    slow: bool,
) -> Result<Report> {
    let app = fixture.open(root)?;
    app.stage_benchmark_sync_data(period)?;
    let (host, collector, status) = start_host(&app, votes.len() as u64)?;
    let mut sync = Endpoint::connect(&host, 2, TarcapVersion::V5, &status)?;
    let mut source = Endpoint::connect(&host, 3, TarcapVersion::V6, &status)?;
    let mut sink = Endpoint::connect(&host, 4, TarcapVersion::V6, &status)?;
    wait_for_peers(&host, 3)?;
    let sink_id = sink.id;
    let trace = host.trace_benchmark_writes()?;
    let cpu = process_cpu()?;
    let clock = Instant::now();
    let groups = thread::scope(|scope| {
        let (sent, received) = mpsc::channel();
        let sink = &mut sink;
        let sink_thread = scope.spawn(move || -> Result<()> {
            for vote in votes {
                let (receipt, bytes) = sink.receive(PacketType::VotePacket)?;
                ensure!(
                    bytes.as_ref() == vote.packet,
                    "Vote order or wire bytes changed"
                );
                sent.send(receipt)?;
            }
            Ok(())
        });
        let mut groups = Vec::new();
        let mut request = RlpStream::new_list(1);
        request.append(&0u8);
        let request = request.out();
        let result = (|| -> Result<()> {
            for batch in votes.chunks(votes_per_group) {
                let sync_id = sync.id;
                let (times, offers) = run_group(&mut sync, &mut source, &request, batch, slow)?;
                ensure!(times.payload.as_ref() == payload, "Sync wire bytes changed");
                let receipts = (0..batch.len())
                    .map(|_| received.recv_timeout(WAIT))
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                groups.push(check_group(
                    &trace,
                    batch,
                    payload.len(),
                    sync_id,
                    sink_id,
                    times,
                    offers,
                    receipts,
                    slow,
                )?);
            }
            Ok(())
        })();
        if result.is_err() {
            host.request_stop();
        }
        let sink_result = sink_thread.join().expect("Vote sink thread");
        result?;
        sink_result?;
        Ok::<_, anyhow::Error>(groups)
    })?;
    let elapsed = clock.elapsed();
    let cpu = process_cpu()? - cpu;

    let reservations = host.benchmark_packet_reservations()?;
    ensure!(
        reservations == (0, 0),
        "Retained packet reservations {reservations:?}"
    );
    let snapshot = collector.snapshot();
    for (version, kind, count) in [
        (5, "GetPbftSyncPacket", groups.len()),
        (6, "VotePacket", votes.len()),
    ] {
        let row = snapshot
            .rows
            .iter()
            .find(|row| row.version == version && row.kind == kind)
            .context("Missing native packet telemetry")?;
        ensure!(
            row.received == count as u64
                && row.admitted == count as u64
                && row.outcomes.get("domain_accepted") == Some(&(count as u64)),
            "{kind}: expected {count}, received {}, admitted {}, outcomes {:?}",
            row.received,
            row.admitted,
            row.outcomes
        );
    }
    let sync_writes = snapshot
        .rows
        .iter()
        .find(|row| row.version == 5 && row.kind == "PbftSyncPacket")
        .context("Missing sync write counts")?;
    let vote_writes = snapshot
        .rows
        .iter()
        .find(|row| row.version == 6 && row.kind == "VotePacket")
        .context("Missing vote write counts")?;
    ensure!(
        sync_writes.outbound == groups.len() as u64 && vote_writes.outbound == votes.len() as u64,
        "Unexpected total sync or vote writes"
    );
    let sources = groups
        .iter()
        .flat_map(|group| {
            std::iter::once(&group.sync)
                .chain(&group.votes)
                .map(|timing| timing.sample.write.start.source_id)
        })
        .collect::<Vec<_>>();
    ensure!(
        sources.windows(2).all(|ids| ids[0] < ids[1]),
        "Source order changed"
    );
    host.stop_and_join();
    Ok(Report {
        groups,
        clock,
        elapsed,
        cpu,
    })
}

fn start_host(
    app: &rustaxa_execution::ProductionApplication,
    max_round: u64,
) -> Result<(ProductionNetworkHost, Arc<PacketCollector>, Vec<u8>)> {
    start_host_with_settings(app, max_round, 4, Duration::from_secs(600))
}

fn start_host_with_settings(
    app: &rustaxa_execution::ProductionApplication,
    max_round: u64,
    max_peers: usize,
    transaction_interval: Duration,
) -> Result<(ProductionNetworkHost, Arc<PacketCollector>, Vec<u8>)> {
    let collector = Arc::new(PacketCollector::default());
    let keys = Arc::new(test_node_keys()?);
    let host = ProductionNetworkHost::start_with_keys_and_observers(
        app,
        ProductionNetworkSettings {
            socket: SocketSettings {
                listen: "127.0.0.1:0".parse()?,
                max_peers,
            },
            transaction_interval,
            peer_blacklist_timeout: Duration::ZERO,
            disable_peer_blacklist: true,
            transaction_cache_size: 16_384,
            chain_id: CHAIN_ID,
            wallet_secrets: Vec::new(),
            vote_accepting_periods: 1,
            vote_accepting_rounds: max_round + 1,
            vote_accepting_steps: 0,
            sync_level_size: 25,
            pressure: PressureConfig::default(),
            discovery: None,
            public_observations: false,
            metrics_enabled: false,
        },
        keys,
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
    Ok((host, collector, status))
}

#[allow(
    clippy::too_many_arguments,
    reason = "Checks each independent observer for the same group."
)]
fn check_group(
    trace: &WriteTrace,
    expected: &[VoteFixture],
    sync_bytes: usize,
    sync_id: NodeId,
    sink_id: NodeId,
    sync: SyncReceipt,
    offers: Vec<Instant>,
    receipts: Vec<Instant>,
    slow: bool,
) -> Result<Group> {
    let deadline = Instant::now() + WAIT;
    let mut samples = Vec::new();
    loop {
        samples.extend(trace.take());
        if samples.len() > expected.len() {
            break;
        }
        ensure!(
            Instant::now() < deadline,
            "Effect acknowledgments did not complete"
        );
        thread::sleep(Duration::from_micros(100));
    }
    ensure!(
        samples.len() == expected.len() + 1,
        "Unexpected write count"
    );
    let mut sync_timing = None;
    let mut vote_samples = BTreeMap::new();
    for sample in samples {
        let write = &sample.write.start;
        match write.packet {
            PacketType::PbftSyncPacket => {
                ensure!(
                    sync_timing.is_none() && write.target == sync_id && write.bytes == sync_bytes,
                    "Unexpected sync write"
                );
                sync_timing = Some(Timings {
                    offer: sync.offer,
                    receipt: sync.receipt,
                    sample,
                });
            }
            PacketType::VotePacket => {
                ensure!(write.target == sink_id, "Unexpected vote write target");
                ensure!(
                    vote_samples.insert(write.object_hash, sample).is_none(),
                    "Duplicate vote write"
                );
            }
            _ => anyhow::bail!("Unexpected write type"),
        }
    }
    let sync_timing = sync_timing.context("Missing sync write")?;
    sync_timing.verify()?;
    let write = &sync_timing.sample.write;
    ensure!(
        write.start.started <= sync.pending
            && sync.pending <= sync.read_start
            && sync.read_start <= sync.receipt,
        "Sync read timestamps are out of order"
    );
    if slow {
        ensure!(
            write.completed >= sync.read_start
                && sync.read_start - sync.pending >= READ_PAUSE
                && offers
                    .iter()
                    .all(|offer| *offer >= sync.pending && *offer < sync.read_start),
            "Vote offers did not fall within a blocked sync write"
        );
    }
    let votes = expected
        .iter()
        .zip(offers)
        .zip(receipts)
        .map(|((vote, offer), receipt)| {
            let sample = vote_samples
                .remove(&vote.hash.0)
                .context("Missing canonical vote acknowledgment")?;
            ensure!(
                sample.write.start.bytes == vote.packet.len(),
                "Unexpected vote length"
            );
            let timing = Timings {
                offer,
                receipt,
                sample,
            };
            timing.verify()?;
            Ok(timing)
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(Group {
        sync: sync_timing,
        pending: sync.pending,
        read_start: sync.read_start,
        votes,
    })
}

fn process_cpu() -> Result<Duration> {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
    // SAFETY: usage points to writable storage for a libc::rusage.
    if unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) } == -1 {
        return Err(io::Error::last_os_error().into());
    }
    // SAFETY: the successful getrusage call initialized usage.
    let usage = unsafe { usage.assume_init() };
    let duration = |time: libc::timeval| -> Result<Duration> {
        Ok(Duration::from_secs(u64::try_from(time.tv_sec)?)
            + Duration::from_micros(u64::try_from(time.tv_usec)?))
    };
    Ok(duration(usage.ru_utime)? + duration(usage.ru_stime)?)
}
