//! Checks transaction diagnostic fixtures through the native scheduler.

#![cfg(feature = "packet_pipeline_bench")]

#[path = "../benches/packet_pipeline_support/checks.rs"]
mod checks;
#[path = "../benches/packet_pipeline_support/fixtures.rs"]
mod fixtures;
#[allow(dead_code, reason = "The standalone benchmark writes result rows.")]
#[path = "../benches/packet_pipeline_support/results.rs"]
mod results;
#[allow(dead_code, reason = "The standalone benchmark runs multiple trials.")]
#[path = "../benches/packet_pipeline_support/workload.rs"]
mod workload;

use anyhow::{Context, Result};
use serde_json::{Value, json};
use workload::Options;

fn run(args: &str) -> Result<Value> {
    let options = Options::parse(args.split_whitespace().map(str::to_owned))?
        .context("Missing diagnostic options")?;
    let row = workload::run(&options, 1)?;
    assert_eq!(row["completion"]["outstanding_packet_slots"], 0);
    assert_eq!(row["completion"]["outstanding_payload_bytes"], 0);
    assert_eq!(row["useful_work"]["other_transaction_packet_members"], 0);
    Ok(row)
}

#[test]
fn warm_batches_hit_all_eight_members_for_each_sender_distribution() -> Result<()> {
    let same = run("--case tx-warm-known --groups 6 --senders 1 --sinks 2")?;
    let interleaved = run("--case tx-warm-known --groups 6 --senders 4 --sinks 2")?;
    let distinct = run("--case tx-warm-known --groups 6 --senders 8 --sinks 2")?;
    assert_eq!(
        same["first_batch_sender_indices"],
        json!([0, 0, 0, 0, 0, 0, 0, 0])
    );
    assert_eq!(
        interleaved["first_batch_sender_indices"],
        json!([0, 1, 2, 3, 0, 1, 2, 3])
    );
    assert_eq!(
        distinct["first_batch_sender_indices"],
        json!([0, 1, 2, 3, 4, 5, 6, 7])
    );
    assert_ne!(interleaved["fixture_keccak256"], same["fixture_keccak256"]);
    assert_ne!(
        interleaved["fixture_keccak256"],
        distinct["fixture_keccak256"]
    );
    assert_ne!(same["fixture_keccak256"], distinct["fixture_keccak256"]);
    for row in [same, interleaved, distinct] {
        assert_eq!(row["transaction_verification_cache"]["hits"], 48);
        assert_eq!(row["transaction_verification_cache"]["misses"], 0);
        assert_eq!(row["useful_work"]["new_transaction_packet_members"], 0);
        assert_eq!(row["useful_work"]["known_transaction_packet_members"], 48);
        assert_eq!(row["useful_work"]["acknowledged_transaction_members"], 16);
    }
    Ok(())
}

#[test]
fn fresh_and_mixed_batches_keep_member_outcomes_and_gossip_order() -> Result<()> {
    let fresh = run("--case tx-fresh --groups 6 --senders 8 --sinks 2")?;
    let mixed = run("--case tx-mixed --groups 6 --senders 8 --sinks 2")?;
    assert_eq!(
        fresh["first_batch_sender_indices"],
        json!([0, 1, 2, 3, 4, 5, 6, 7])
    );
    assert_eq!(fresh["transaction_verification_cache"]["hits"], 0);
    assert_eq!(fresh["transaction_verification_cache"]["misses"], 48);
    assert_eq!(fresh["useful_work"]["new_transaction_packet_members"], 48);
    assert_eq!(fresh["useful_work"]["known_transaction_packet_members"], 0);
    assert_eq!(fresh["useful_work"]["acknowledged_transaction_members"], 96);
    assert_eq!(mixed["useful_work"]["new_transaction_packet_members"], 24);
    assert_eq!(mixed["useful_work"]["known_transaction_packet_members"], 24);
    assert_eq!(mixed["useful_work"]["acknowledged_transaction_members"], 80);
    Ok(())
}

#[test]
fn cache_eviction_preserves_known_members() -> Result<()> {
    let row = run("--case tx-over-capacity-known --senders 1")?;
    assert_eq!(
        row["useful_work"]["known_transaction_packet_members"],
        3_072
    );
    assert!(
        row["transaction_verification_cache"]["misses"]
            .as_u64()
            .context("Missing cache misses")?
            >= 1_024
    );
    Ok(())
}

#[test]
#[ignore = "native deep transaction gossip benchmark"]
fn deep_transaction_gossip_tracks_unique_delivery() -> Result<()> {
    use std::{collections::BTreeSet, time::Duration};

    use bytes::Bytes;
    use fixtures::{Fixture, SenderPhase, transaction_packet};
    use k256::ecdsa::SigningKey;
    use rlp::Rlp;
    use rustaxa_execution::production_owner::socket_host::{
        NetworkObservation,
        benchmark::{BenchmarkAdmission, BenchmarkSink, Pipeline},
    };
    use rustaxa_network::packet::PacketType;
    use rustaxa_network::telemetry::PacketOutcome;
    use rustaxa_network::transport::PACKET_LIMIT;
    use rustaxa_types::{ethereum::NodeId, keccak256};

    fn node(id: u8) -> NodeId {
        let key = SigningKey::from_slice(&[id; 32]).unwrap();
        let point = key.verifying_key().to_sec1_point(false);
        NodeId::new(point.as_bytes()[1..].try_into().unwrap())
    }

    fn drain_transactions(
        pipeline: &Pipeline,
        allowed: &BTreeSet<ethereum_types::H256>,
        observed: &mut BTreeSet<ethereum_types::H256>,
    ) -> Result<()> {
        for observation in pipeline.take_observations()? {
            match observation {
                NetworkObservation::Transaction(hash) => {
                    let hash = ethereum_types::H256(hash);
                    assert!(allowed.contains(&hash));
                    assert!(observed.insert(hash));
                }
                NetworkObservation::Dag(_) => anyhow::bail!("unexpected DAG observation"),
            }
        }
        Ok(())
    }

    let targets: usize = std::env::var("RUSTAXA_T26_TARGETS")
        .unwrap_or_else(|_| "4".to_owned())
        .parse()?;
    let passes: usize = std::env::var("RUSTAXA_T26_PASSES")
        .unwrap_or_else(|_| "12".to_owned())
        .parse()?;
    let mode = std::env::var("RUSTAXA_T26_MODE").unwrap_or_else(|_| "diverse".to_owned());
    let known_depth: [usize; 4] = match mode.as_str() {
        "diverse" => [0, 21, 43, 10],
        "uniform0" => [0; 4],
        "uniform21" => [21; 4],
        "uniform43" => [43; 4],
        _ => anyhow::bail!("unknown T26 peer knowledge mode"),
    };
    let remote = std::env::var_os("RUSTAXA_T26_REMOTE").is_some();
    let expect_prefix_stall = std::env::var_os("RUSTAXA_T26_EXPECT_PREFIX_STALL").is_some();
    assert!((1..=10).contains(&targets) && (1..=32).contains(&passes));
    assert!(!remote || passes >= 11);
    let directory = tempfile::tempdir()?;
    let fixture = Fixture::with_senders(directory.path(), 128, 0)?;
    let application = fixture.open(&directory.path().join("node"))?;
    let sink = BenchmarkSink::new(true);
    let pipeline = Pipeline::start(&application, sink.clone(), None, Duration::from_secs(3_600))?;
    let source = pipeline.add_peer(node(1))?;
    let mut transactions = Vec::with_capacity(8_192);
    let mut input_hashes = Vec::with_capacity(8_192 * 32);
    let mut all_hashes = BTreeSet::new();
    for index in 0..8_192 {
        let bytes =
            fixture.transaction_from(SenderPhase::Measured, index % 128, (index / 128) as u64)?;
        let hash = keccak256(&bytes);
        input_hashes.extend_from_slice(hash.as_bytes());
        assert!(all_hashes.insert(hash));
        transactions.push(bytes);
    }
    let input_by_hash = transactions
        .iter()
        .map(|bytes| (keccak256(bytes), bytes.as_slice()))
        .collect::<std::collections::BTreeMap<_, _>>();
    let mut source_observed = BTreeSet::new();
    for (index, batch) in transactions.chunks(128).enumerate() {
        assert_eq!(
            source.submit(
                PacketType::TransactionPacket,
                Bytes::from(transaction_packet(batch, &[]))
            ),
            BenchmarkAdmission::Queued
        );
        if index % 4 == 3 {
            pipeline.barrier(false)?;
            drain_transactions(&pipeline, &all_hashes, &mut source_observed)?;
        }
    }
    pipeline.barrier(false)?;
    drain_transactions(&pipeline, &all_hashes, &mut source_observed)?;
    assert_eq!(source_observed.len(), transactions.len());
    if std::env::var_os("RUSTAXA_T26_PROFILE").is_some() {
        let costs = pipeline
            .transaction_cost_report()?
            .context("transaction stage costs unavailable")?;
        println!("T26_SOURCE_PROFILE {}", costs.to_json());
    }
    assert_eq!(
        application
            .query_client()
            .transaction_pool_status()?
            .queue_size,
        8_192
    );
    let peers = (0..targets)
        .map(|index| pipeline.add_peer(node(index as u8 + 16)))
        .collect::<Result<Vec<_>>>()?;
    let mut known_prefix_hashes = Vec::with_capacity(targets);
    for (index, target) in peers.iter().enumerate() {
        let depth = known_depth[index % known_depth.len()];
        let mut known = Vec::with_capacity(depth * 128);
        for nonce in 0..depth {
            for sender in 0..128 {
                known.push(transactions[nonce * 128 + sender].clone());
            }
        }
        known_prefix_hashes.push(
            known
                .iter()
                .map(|bytes| keccak256(bytes))
                .collect::<BTreeSet<_>>(),
        );
        for (batch_index, batch) in known.chunks(128).enumerate() {
            assert_eq!(
                target.submit(
                    PacketType::TransactionPacket,
                    Bytes::from(transaction_packet(batch, &[]))
                ),
                BenchmarkAdmission::Queued
            );
            if batch_index % 16 == 15 {
                pipeline.barrier(false)?;
                assert!(pipeline.take_observations()?.is_empty());
            }
        }
        pipeline.barrier(false)?;
        assert!(pipeline.take_observations()?.is_empty());
        if depth != 0 {
            assert!(pipeline.peer_knows_transaction(
                target.peer(),
                keccak256(&transactions[(depth - 1) * 128]).0
            )?);
        }
    }
    let before = pipeline.barrier(false)?;
    assert_eq!(before.transaction_members.new, 8_192);
    assert_eq!(
        before.transaction_members.known,
        (0..targets)
            .map(|index| known_depth[index % known_depth.len()] * 128)
            .sum::<usize>() as u64
    );
    assert_eq!(before.transaction_members.other, 0);
    assert_eq!(before.dispatch_errors, 0);
    assert_eq!(
        (
            before.queued,
            before.outstanding_slots,
            before.outstanding_bytes
        ),
        (0, 0, 0)
    );
    sink.reset();
    let mut full = vec![0_u64; targets];
    let mut advertised = vec![0_u64; targets];
    let mut packet_bytes = vec![0_u64; targets];
    let mut useful_body_bytes = vec![0_u64; targets];
    let mut unique = vec![BTreeSet::new(); targets];
    let mut delivered_digest = Vec::new();
    let mut remote_packets = Vec::new();
    for _ in 0..passes {
        pipeline.barrier_with_gossip(1)?;
        let snapshot = sink.snapshot();
        assert_eq!(snapshot.total.failed, 0);
        let mut pass_full = 0_u64;
        for packet in snapshot.packets.as_ref().unwrap() {
            if packet.kind != PacketType::TransactionPacket {
                continue;
            }
            let target = peers
                .iter()
                .position(|peer| peer.peer() == &packet.peer)
                .context("Transaction gossip went to an unexpected session")?;
            let envelope = Rlp::new(&packet.payload);
            let members = envelope.at(0)?;
            let hashes = envelope.at(1)?.as_list::<ethereum_types::H256>()?;
            assert!(members.item_count()? <= 500 && hashes.len() <= 5_000);
            assert!(packet.payload.len() + 1 < PACKET_LIMIT);
            packet_bytes[target] += packet.payload.len() as u64;
            full[target] += members.item_count()? as u64;
            pass_full += members.item_count()? as u64;
            advertised[target] += hashes.len() as u64;
            for hash in &hashes {
                assert!(all_hashes.contains(hash));
                assert!(!known_prefix_hashes[target].contains(hash));
            }
            for member in members.iter() {
                useful_body_bytes[target] += member.as_raw().len() as u64;
                let hash = keccak256(member.as_raw());
                assert!(all_hashes.contains(&hash));
                assert_eq!(input_by_hash.get(&hash).copied(), Some(member.as_raw()));
                assert!(!known_prefix_hashes[target].contains(&hash));
                assert!(unique[target].insert(hash));
                assert!(pipeline.peer_knows_transaction(peers[target].peer(), hash.0)?);
            }
            delivered_digest.push(target as u8);
            delivered_digest.extend_from_slice(keccak256(&packet.payload).as_bytes());
            if remote && target == 0 {
                remote_packets.push(packet.payload.clone());
            }
        }
        assert_eq!(snapshot.total.transaction_members, pass_full);
        sink.reset();
    }
    let after = pipeline.barrier(false)?;
    assert_eq!(
        after.transaction_members.new,
        before.transaction_members.new
    );
    assert_eq!(
        after.transaction_members.known,
        before.transaction_members.known
    );
    assert_eq!(after.transaction_members.other, 0);
    assert_eq!(after.dispatch_errors, 0);
    assert_eq!(
        (
            after.queued,
            after.outstanding_slots,
            after.outstanding_bytes
        ),
        (0, 0, 0)
    );
    assert_eq!(
        application
            .query_client()
            .transaction_pool_status()?
            .queue_size,
        8_192
    );
    let undelivered = unique
        .iter()
        .enumerate()
        .map(|(index, hashes)| {
            let known = known_depth[index % known_depth.len()] * 128;
            let unseen = 8_192 - known;
            assert!(hashes.len() <= unseen);
            if expect_prefix_stall && passes >= 11 {
                assert_eq!(hashes.len(), 5_500_usize.saturating_sub(known));
            }
            unseen - hashes.len()
        })
        .collect::<Vec<_>>();
    println!(
        "T26_PIPELINE input={:#x} mode={mode} targets={targets} passes={passes} full={full:?} hashes={advertised:?} packet_bytes={packet_bytes:?} useful_body_bytes={useful_body_bytes:?} unique={:?} undelivered={undelivered:?} gossip_cpu_ns={} gossip_wall_ns={} digest={:#x}",
        keccak256(&input_hashes),
        unique.iter().map(BTreeSet::len).collect::<Vec<_>>(),
        after.gossip_cpu_ns - before.gossip_cpu_ns,
        after.gossip_ns - before.gossip_ns,
        keccak256(&delivered_digest)
    );
    pipeline.stop();
    if remote {
        let receiver = fixture.open(&directory.path().join("receiver"))?;
        let remote_pipeline = Pipeline::start(
            &receiver,
            BenchmarkSink::new(false),
            None,
            Duration::from_secs(3_600),
        )?;
        let origin = remote_pipeline.add_peer(node(50))?;
        let initial_known = known_depth[0] * 128;
        let mut remote_observed = BTreeSet::new();
        let mut preload = Vec::with_capacity(initial_known);
        for nonce in 0..known_depth[0] {
            for sender in 0..128 {
                preload.push(transactions[nonce * 128 + sender].clone());
            }
        }
        for (index, batch) in preload.chunks(128).enumerate() {
            assert_eq!(
                origin.submit(
                    PacketType::TransactionPacket,
                    Bytes::from(transaction_packet(batch, &[]))
                ),
                BenchmarkAdmission::Queued
            );
            if index % 16 == 15 {
                remote_pipeline.barrier(false)?;
                drain_transactions(&remote_pipeline, &all_hashes, &mut remote_observed)?;
            }
        }
        let preload_done = remote_pipeline.barrier(false)?;
        drain_transactions(&remote_pipeline, &all_hashes, &mut remote_observed)?;
        assert_eq!(remote_observed.len(), initial_known);
        assert_eq!(preload_done.transaction_members.new, initial_known as u64);
        assert_eq!(preload_done.dispatch_errors, 0);
        for (index, packet) in remote_packets.into_iter().enumerate() {
            assert_eq!(
                origin.submit(PacketType::TransactionPacket, Bytes::from(packet)),
                BenchmarkAdmission::Queued
            );
            if index % 4 == 3 {
                remote_pipeline.barrier(false)?;
                drain_transactions(&remote_pipeline, &all_hashes, &mut remote_observed)?;
            }
        }
        let admitted = remote_pipeline.barrier(false)?;
        drain_transactions(&remote_pipeline, &all_hashes, &mut remote_observed)?;
        assert_eq!(remote_observed.len(), initial_known + unique[0].len());
        assert!(unique[0].iter().all(|hash| remote_observed.contains(hash)));
        assert_eq!(
            admitted.transaction_members.new,
            (initial_known + unique[0].len()) as u64
        );
        assert_eq!(admitted.transaction_members.known, 0);
        assert_eq!(admitted.transaction_members.other, 0);
        assert_eq!(admitted.dispatch_errors, 0);
        assert_eq!(
            receiver
                .query_client()
                .transaction_pool_status()?
                .queue_size,
            (initial_known + unique[0].len()) as u64
        );
        let newly_delivered = known_depth[0] * 128;
        for transaction in &transactions[newly_delivered..newly_delivered + 8] {
            assert!(unique[0].contains(&keccak256(transaction)));
        }
        let dag = fixture.dag_with_references(
            fixture.genesis_pivot(),
            1,
            1_700_000_000,
            Vec::new(),
            &transactions[newly_delivered..newly_delivered + 8],
            0,
        )?;
        assert_eq!(
            origin.submit(PacketType::DagBlockPacket, Bytes::from(dag.packet)),
            BenchmarkAdmission::Queued
        );
        let resolved = remote_pipeline.barrier(false)?;
        assert_eq!(resolved.dispatch_errors, 0);
        assert_eq!(
            resolved
                .terminal_outcomes
                .terminal(PacketType::DagBlockPacket, PacketOutcome::DomainAccepted),
            1
        );
        let mut observed_dag = 0;
        for observation in remote_pipeline.take_observations()? {
            match observation {
                NetworkObservation::Dag(bytes) => {
                    assert_eq!(bytes, dag.block_rlp);
                    observed_dag += 1;
                }
                NetworkObservation::Transaction(_) => anyhow::bail!("late transaction observation"),
            }
        }
        assert_eq!(observed_dag, 1);
        println!(
            "T26_REMOTE preloaded={initial_known} newly_admitted={} dag_accepted=1",
            unique[0].len()
        );
        remote_pipeline.stop();
    }
    Ok(())
}
