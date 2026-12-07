use std::{hint::black_box, time::Instant};

use anyhow::{Context, Result, ensure};
use bytes::Bytes;
use ethereum_types::H256;
use rustaxa_consensus::network::service::NetworkStatusPacketBuildRequest;
use rustaxa_execution::{
    ProductionApplication,
    production_owner::socket_host::benchmark::{
        BenchmarkAdmission, BenchmarkSink, Pipeline, pin_current_thread,
    },
};
use rustaxa_network::{
    packet::PacketType,
    peers::{PeerRef, SessionId},
    telemetry::{PacketCollector, PacketObjectReference},
};
use rustaxa_types::keccak256;
use serde_json::{Value, json};

use crate::fixtures::{Fixture, transaction_packet};

use super::{
    BATCH_SIZE, Case, Options, SYNC, TRANSACTION, node,
    results::{self, ns, per_item, rate, since, thread_cpu_ns},
};

pub(super) fn sync(
    mut row: Value,
    application: &ProductionApplication,
    fixture: &Fixture,
    pipeline: &Pipeline,
    sink: &BenchmarkSink,
    collector: &PacketCollector,
    producer_cpu: Option<usize>,
) -> Result<Value> {
    let head = application.query_client().final_chain_block_by_number(0)?;
    ensure!(head.found, "Missing FinalChain genesis header");
    let (packet, hash) = fixture.sync_response(H256(head.hash))?;
    row["fixture_keccak256"] = json!(format!("{:#x}", keccak256(&packet)));
    let ingress = pipeline.add_peer_at_period(node(1), 1)?;
    let periodic_status =
        application
            .network_client()
            .build_status_packet(NetworkStatusPacketBuildRequest {
                initial: false,
                local_pbft_chain_size: 1,
                local_pbft_round: 1,
                local_dag_level: 0,
            })?;
    ensure!(
        periodic_status.status == 0,
        "Could not build the source periodic Status packet"
    );
    let periodic_status = Bytes::from(periodic_status.packet_rlp);
    // Native sync policy waits for two periodic Status packets from a peer one period ahead.
    for expected_active in [false, true] {
        ensure!(
            ingress.submit(PacketType::StatusPacket, periodic_status.clone())
                == BenchmarkAdmission::Queued,
            "Periodic Status packet did not enter the queue"
        );
        pipeline.barrier(false)?;
        ensure!(
            pipeline.sync_status()?.active == expected_active,
            "Unexpected sync decision after periodic Status"
        );
    }
    let active = pipeline.sync_status()?;
    ensure!(
        active.active
            && active.generation != 0
            && active.peer_id == ingress.peer().node.0.0
            && active.request_period == 1,
        "Status did not start the matching PBFT sync generation"
    );
    let recorded = sink
        .snapshot()
        .packets
        .context("Missing exact sync capture")?;
    let request = recorded
        .iter()
        .filter(|packet| packet.kind == PacketType::GetPbftSyncPacket)
        .collect::<Vec<_>>();
    ensure!(
        request.len() == 1
            && request[0].peer == *ingress.peer()
            && request[0].payload == [0xc1, 0x01],
        "Unexpected PBFT sync request bytes or destination"
    );
    let before = pipeline.barrier(false)?;
    sink.reset();
    let packet_len = packet.len();
    let started = std::thread::scope(|scope| {
        scope
            .spawn(|| -> Result<Instant> {
                if let Some(cpu) = producer_cpu {
                    pin_current_thread(cpu)?;
                }
                let started = Instant::now();
                ensure!(
                    ingress.submit(SYNC, Bytes::from(packet)) == BenchmarkAdmission::Queued,
                    "PBFT sync response did not enter the queue"
                );
                Ok(started)
            })
            .join()
            .map_err(|_| anyhow::anyhow!("Sync producer panicked"))?
    })?;
    let admission = pipeline.barrier(false)?;
    let delivery = pipeline.barrier(true)?;
    let after = application.query_client().consensus_live_status()?;
    let sync_status = pipeline.sync_status()?;
    let snapshot = collector.snapshot();
    pipeline.stop();
    ensure!(
        admission.dispatched == before.dispatched + 1
            && admission.dispatch_errors == before.dispatch_errors
            && admission.queued == 0
            && admission.outstanding_bytes == 0,
        "PBFT sync dispatch did not drain"
    );
    ensure!(
        delivery.dispatched == admission.dispatched && delivery.outstanding_bytes == 0,
        "PBFT sync delivery left pending work"
    );
    ensure!(
        after.sync_queue_size == 1
            && after.finalized_chain_size == 0
            && sync_status.generation == active.generation,
        "Matching PBFT sync packet did not enqueue the certified period exactly once"
    );
    let traces = snapshot
        .traces
        .iter()
        .filter(|trace| trace.source.packet_type == SYNC)
        .collect::<Vec<_>>();
    ensure!(
        traces.len() == 1
            && traces[0].complete
            && traces[0].outcome == "domain_accepted"
            && traces[0].references
                == [PacketObjectReference::Pbft {
                    period: 1,
                    hash: hash.0
                }],
        "PBFT sync outcome or observed block differs from the fixture"
    );
    let delivered = sink.snapshot();
    ensure!(
        delivered.packets.as_ref().is_some_and(|packets| {
            packets.iter().all(|packet| {
                packet.kind == PacketType::StatusPacket && packet.peer == *ingress.peer()
            })
        }) && delivered.total.failed == 0,
        "PBFT sync response produced unexpected egress"
    );
    row["sync"] = json!({
        "matching_session": ingress.peer().session.0,
        "matching_generation": active.generation,
        "requested_period": active.request_period,
        "enqueued_periods": after.sync_queue_size,
        "certified_block_hash": format!("{hash:#x}"),
        "finalized_period": after.finalized_chain_size,
        "offered_packets": 1,
        "offered_payload_bytes": packet_len,
        "setup_request_payload_bytes": request[0].payload.len(),
        "queued_inputs": 1,
        "terminal_packets": 1,
        "admission_elapsed_ns": since(started, admission.at),
        "delivery_elapsed_ns": since(started, delivery.at),
        "scheduler_admission_cpu_ns": admission.scheduler_cpu_ns.zip(before.scheduler_cpu_ns).map(|(after, before)| after - before),
        "scheduler_delivery_cpu_ns": delivery.scheduler_cpu_ns.zip(admission.scheduler_cpu_ns).map(|(after, before)| after - before),
        "queued_packets": delivery.queued,
        "outstanding_packet_slots": delivery.outstanding_slots,
        "outstanding_payload_bytes": delivery.outstanding_bytes,
    });
    row["packet_collector"] = results::collector(snapshot);
    row["memory_sink"] = results::sink(&delivered, started);
    Ok(row)
}

pub(super) fn sink_control(options: &Options) -> Result<Value> {
    let member = rlp::encode(&[0x40_u8; 100].as_slice()).to_vec();
    let payload = transaction_packet(&vec![member; BATCH_SIZE], &[]);
    let peers = (0..options.sinks)
        .map(|index| PeerRef::new(node(index as u8 + 2), SessionId(index as u64 + 2)))
        .collect::<Vec<_>>();
    let sink = BenchmarkSink::new(options.exact);
    let mut writer = sink.writer();
    let attempts = options.groups as u64;
    if let Some(&cpu) = options.producer_cpus.first() {
        pin_current_thread(cpu)?;
    }
    let start = Instant::now();
    let cpu = thread_cpu_ns();
    for index in 0..options.groups {
        let peer = &peers[index % peers.len()];
        writer(black_box(peer), TRANSACTION, black_box(payload.as_slice()))?;
    }
    let elapsed = ns(start.elapsed());
    let cpu = thread_cpu_ns()
        .zip(cpu)
        .map(|(after, before)| after - before);
    let snapshot = sink.seal();
    ensure!(
        snapshot.total.accepted == attempts
            && snapshot.total.accepted_bytes == attempts * payload.len() as u64
            && snapshot.total.transaction_members == attempts * BATCH_SIZE as u64,
        "Sink control totals disagree"
    );
    Ok(json!({
        "elapsed_ns": elapsed,
        "attempts": attempts,
        "payload_bytes_per_attempt": payload.len(),
        "transaction_members_per_attempt": BATCH_SIZE,
        "attempts_per_second": rate(attempts, elapsed),
        "thread_cpu_ns": cpu,
        "cpu_ns_per_write": per_item(cpu, attempts),
        "memory_sink": results::sink(&snapshot, start),
    }))
}

pub(super) fn directory() -> Result<tempfile::TempDir> {
    let state = std::env::var_os("RUSTAXA_PIPELINE_STATE")
        .map_or_else(std::env::temp_dir, std::path::PathBuf::from);
    Ok(tempfile::tempdir_in(state)?)
}

pub(super) fn fixture(root: &std::path::Path, options: &Options) -> Result<Fixture> {
    if options.case.is_dag()
        && let Some(proposers) = std::env::var_os("RUSTAXA_PACKET_PIPELINE_DAG_PROPOSERS")
    {
        let proposers: usize = proposers
            .to_str()
            .context("DAG proposer count must be UTF-8")?
            .parse()
            .context("Invalid DAG proposer count")?;
        ensure!(
            options.case != Case::DagRepeated && options.unique_groups >= proposers,
            "Multiple DAG proposers require at least one fresh block per proposer"
        );
        return Fixture::with_dag_proposers(root, proposers);
    }
    let fresh = options.case == Case::Fresh;
    if fresh || options.senders > 1 || options.case.is_tx_diagnostic() {
        Fixture::with_senders(
            root,
            options.senders,
            if fresh { options.warmup_groups } else { 0 },
        )
    } else {
        Fixture::new(root)
    }
}
