//! Replays repair replies through the socket-free production scheduler.

use crate::fixtures::{DagFixture, Fixture, SenderPhase};
use anyhow::{Context, Result, ensure};
use bytes::Bytes;
use k256::ecdsa::SigningKey;
use rlp::RlpStream;
use rustaxa_execution::production_owner::socket_host::{
    NetworkObservation,
    benchmark::{BenchmarkAdmission, BenchmarkSink, Pipeline},
};
use rustaxa_network::{
    packet::PacketType,
    telemetry::{PacketCollector, PacketOutcome},
};
use rustaxa_types::{
    ethereum::NodeId,
    keccak256,
    validator_signals::consensus::{DAG_ADMISSION, DAG_REPAIR},
};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

const SYNC: PacketType = PacketType::DagSyncPacket;

fn packet(txs: &[Vec<u8>], blocks: &[DagFixture]) -> Bytes {
    let mut out = RlpStream::new_list(4);
    out.append(&0u64).append(&0u64).begin_list(txs.len());
    for tx in txs {
        out.append_raw(tx, 1);
    }
    out.begin_list(blocks.len());
    for block in blocks {
        out.append_raw(&block.block_rlp, 1);
    }
    Bytes::from(out.out().to_vec())
}

pub fn run() -> Result<()> {
    let case = std::env::args().nth(2).unwrap_or_else(|| "single".into());
    let sizes: &[usize] = match case.as_str() {
        "single" | "varied" | "burst" | "known" => &[1499],
        "chain" | "known-chain" => &[1000, 1000, 1001, 1499],
        "small" | "sparse" => &[78],
        _ => anyhow::bail!("unknown repair case"),
    };
    let dir = tempfile::tempdir()?;
    let fixture = Fixture::with_senders(dir.path(), 128, 0)?;
    let app = fixture.open(&dir.path().join("node"))?;
    let referenced = sizes.iter().sum::<usize>();
    let members = if case == "sparse" { 4500 } else { referenced };
    let mut txs = (0..members)
        .map(|i| fixture.transaction_from(SenderPhase::Measured, i % 128, (i / 128) as u64))
        .collect::<Result<Vec<_>>>()?;
    let mut blocks = Vec::new();
    let mut pivot = fixture.genesis_pivot();
    let mut pos = 0;
    for (i, &size) in sizes.iter().enumerate() {
        let level = i as u64 + 1;
        let block = fixture.dag_with_references(
            pivot,
            level,
            1700000000 + level,
            vec![],
            &txs[pos..pos + size],
            0,
        )?;
        pos += size;
        pivot = block.hash;
        blocks.push(block);
    }
    let next = blocks.len() as u64 + 1;
    let child = fixture.dag_with_references(pivot, next, 1700000000 + next, vec![], &[], 0)?;
    let collector =
        std::env::var_os("RUSTAXA_REPAIR_TRACE").map(|_| Arc::new(PacketCollector::default()));
    let sink = BenchmarkSink::new(true);
    let pipeline = Pipeline::start(
        &app,
        sink.clone(),
        collector.clone(),
        Duration::from_secs(600),
    )?;
    let mut peers = Vec::new();
    for id in 1..=4 {
        let key = SigningKey::from_slice(&[id; 32])?;
        let point = key.verifying_key().to_sec1_point(false);
        peers.push(pipeline.add_peer(NodeId::new(point.as_bytes()[1..].try_into()?))?);
    }
    let preloaded = matches!(case.as_str(), "known" | "known-chain");
    if preloaded {
        for chunk in txs.chunks(78) {
            ensure!(
                peers[3].submit(
                    PacketType::TransactionPacket,
                    Bytes::from(crate::fixtures::transaction_packet(chunk, &[]))
                ) == BenchmarkAdmission::Queued
            );
            pipeline.barrier(false)?;
            ensure!(pipeline.take_observations()?.len() == chunk.len());
        }
    }
    sink.reset();
    let before = DAG_REPAIR.get(2);
    ensure!(
        peers[0].submit(
            PacketType::DagBlockPacket,
            Bytes::from(child.packet.clone())
        ) == BenchmarkAdmission::Queued
    );
    pipeline.barrier(false)?;
    ensure!(DAG_ADMISSION.get(2) == 1, "expected missing parent");
    let query = app.query_client();
    ensure!(!query.dag_block_by_hash(child.hash.0)?.found);
    ensure!(pipeline.take_observations()?.is_empty());
    let requests = sink.snapshot().packets.unwrap();
    ensure!(
        requests.len() == 1
            && requests[0].kind == PacketType::GetDagSyncPacket
            && &requests[0].peer == peers[0].peer()
    );
    println!(
        "missing {:#x} request {:#x}",
        child.hash,
        keccak256(&requests[0].payload)
    );
    sink.reset();
    let mut inputs = Vec::new();
    for i in 0..4 {
        if case == "varied" && i > 0 {
            txs.rotate_left(128);
        }
        let payload = packet(&txs, &blocks);
        println!("input {i} {} {:#x}", payload.len(), keccak256(&payload));
        inputs.push(payload);
    }
    let mut prev = pipeline.barrier(false)?;
    let batch = case == "burst";
    let mut start = Instant::now();
    for (i, (peer, payload)) in peers.iter().zip(inputs).enumerate() {
        if !batch {
            start = Instant::now();
        }
        ensure!(peer.submit(SYNC, payload) == BenchmarkAdmission::Queued);
        if batch && i < 3 {
            continue;
        }
        let now = pipeline.barrier(false)?;
        let count = if batch { 4 } else { 1 };
        let wall = now.at.duration_since(start).as_nanos();
        let cpu = now
            .scheduler_cpu_ns
            .context("scheduler CPU clock unavailable")?
            - prev
                .scheduler_cpu_ns
                .context("scheduler CPU clock unavailable")?;
        let k = u8::from(SYNC) as usize;
        let a = now.dispatch_cost[k];
        let b = prev.dispatch_cost[k];
        if a.count > b.count {
            println!(
                "dispatch {i} ns={} gate={} calls={}",
                a.wall_ns - b.wall_ns,
                a.gate_ns - b.gate_ns,
                a.gate_calls - b.gate_calls
            );
        }
        println!(
            "timing {i} cpu={cpu} wall={wall} alloc={:?}",
            now.scheduler_allocations
                .zip(prev.scheduler_allocations)
                .map(|(x, y)| [x[0] - y[0], x[1] - y[1]])
        );
        println!(
            "outcome {i} {:?} resolved={}",
            (0..5).map(|j| DAG_ADMISSION.get(j)).collect::<Vec<_>>(),
            DAG_REPAIR.get(2) - before
        );
        ensure!(
            now.dispatch_errors == prev.dispatch_errors
                && now.dispatched - prev.dispatched == count
                && now.outstanding_bytes == 0
                && now.outstanding_slots == 0
                && now.queued == 0
        );
        ensure!(
            now.terminal_outcomes
                .terminal(SYNC, PacketOutcome::DomainAccepted)
                - prev
                    .terminal_outcomes
                    .terminal(SYNC, PacketOutcome::DomainAccepted)
                == count
        );
        ensure!(DAG_ADMISSION.get(0) == next - 1 && DAG_ADMISSION.get(1) == i as u64 * (next - 1));
        if collector.is_some() && !batch {
            for (j, source) in peers.iter().enumerate() {
                ensure!(pipeline.peer_knows_dag(source.peer(), pivot.0)? == (j <= i));
                let known = j <= i || (preloaded && j == 3);
                ensure!(
                    pipeline.peer_knows_transaction(source.peer(), keccak256(&txs[0]).0)? == known
                );
            }
        }
        prev = now;
    }
    ensure!(DAG_REPAIR.get(2) == before + 1);
    let observed = pipeline.take_observations()?;
    ensure!(observed.len() == blocks.len());
    for (observation, block) in observed.iter().zip(&blocks) {
        ensure!(matches!(observation, NetworkObservation::Dag(bytes) if *bytes == block.block_rlp));
        let stored = query.dag_block_by_hash(block.hash.0)?;
        ensure!(stored.found && stored.block_rlp == block.block_rlp);
        for peer in &peers {
            ensure!(pipeline.peer_knows_dag(peer.peer(), block.hash.0)?);
        }
    }
    for (index, tx) in txs.iter().enumerate() {
        let hash = keccak256(tx).0;
        let stored = query.transaction_by_hash(hash)?;
        if index < referenced {
            ensure!(stored.found && stored.transaction_rlp == *tx);
        } else {
            ensure!(!stored.found);
        }
        for peer in &peers {
            ensure!(pipeline.peer_knows_transaction(peer.peer(), hash)?);
        }
    }
    ensure!(sink.snapshot().packets.unwrap().is_empty());
    if let Some(collector) = collector {
        let snapshot = collector.snapshot();
        println!("drops {}", snapshot.capture_drops);
        for trace in snapshot
            .traces
            .into_iter()
            .filter(|t| t.source.packet_type == SYNC)
        {
            for s in trace.stages {
                println!(
                    "stage {} {} {} {} {}",
                    trace.source.packet_id, s.to, s.decision, s.start_us, s.end_us
                );
            }
        }
    }
    ensure!(
        peers[0].submit(PacketType::DagBlockPacket, Bytes::from(child.packet))
            == BenchmarkAdmission::Queued
    );
    pipeline.barrier(false)?;
    let retry = query.dag_block_by_hash(child.hash.0)?;
    ensure!(
        retry.found && retry.block_rlp == child.block_rlp,
        "child retry failed"
    );
    pipeline.stop();
    println!("verified {case} {} {} {pivot:#x}", txs.len(), blocks.len());
    Ok(())
}
