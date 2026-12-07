use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::{Arc, atomic::AtomicU64},
    time::Instant,
};

use anyhow::{Context, Result, ensure};
use ethereum_types::H256;
use k256::ecdsa::SigningKey;
use rustaxa_execution::production_owner::socket_host::{
    NetworkObservation,
    benchmark::{BenchmarkIngress, BenchmarkSink, PACKET_KINDS, Pipeline, PipelineCheckpoint},
};
use rustaxa_network::{
    packet::PacketType,
    telemetry::{PacketCollector, PacketOutcome},
};
use rustaxa_types::{ethereum::NodeId, keccak256};
use serde_json::{Value, json};

use super::{
    fixtures::{Fixture, transaction_packet},
    results::{self, per_item, rate, since},
};

#[path = "cohort.rs"]
mod cohort;
#[path = "controls.rs"]
mod controls;
#[path = "dag_workload.rs"]
mod dag_workload;
#[path = "options.rs"]
mod options;
#[path = "producers.rs"]
mod producers;
#[path = "traffic.rs"]
mod traffic;
#[path = "tx_workload.rs"]
mod tx_workload;
#[path = "verification.rs"]
mod verification;

use crate::checks::check_member_counts;

use cohort::transaction_observations;
use controls::{sink_control, sync};
use options::Case;
pub use options::Options;
use producers::{Admission, Phase, offer};
use traffic::{Input, InputId, Traffic};
use verification::{
    check_outcomes, check_terminal_outcomes, delivery_tails, known_by_targets, validate_outputs,
};

const BATCH_SIZE: usize = 8;
const DEFAULT_GROUPS: usize = 32;
const TIMESTAMP: u64 = 1_700_000_000;
const TRANSACTION: PacketType = PacketType::TransactionPacket;
const VOTE: PacketType = PacketType::VotePacket;
const DAG: PacketType = PacketType::DagBlockPacket;
const SYNC: PacketType = PacketType::PbftSyncPacket;
const GET_DAG_SYNC: PacketType = PacketType::GetDagSyncPacket;
const DAG_SYNC: PacketType = PacketType::DagSyncPacket;
const EMPTY_DAG_SYNC: &[u8] = &[0xc4, 0x80, 0x80, 0xc0, 0xc0];

pub fn run(options: &Options, trial: usize) -> Result<Value> {
    let mut row = results::row(options.case.name(), trial, options.parameters());
    if options.case == Case::SinkControl {
        row["control"] = sink_control(options)?;
        return Ok(row);
    }

    let state =
        std::env::var_os("RUSTAXA_PIPELINE_STATE").map_or_else(std::env::temp_dir, PathBuf::from);
    let directory = tempfile::tempdir_in(state)?;
    let fresh = options.case == Case::Fresh;
    let fixture = if fresh || options.senders > 1 || options.case.is_tx_diagnostic() {
        Fixture::with_senders(
            directory.path(),
            options.senders,
            if fresh { options.warmup_groups } else { 0 },
        )?
    } else {
        Fixture::new(directory.path())?
    };
    let application = fixture.open(&directory.path().join("node"))?;
    let collector = options
        .collector
        .then(|| Arc::new(PacketCollector::default()));
    let sink = BenchmarkSink::new(options.exact);
    let pipeline = Pipeline::start(
        &application,
        sink.clone(),
        collector.clone(),
        options.gossip_interval,
    )?;
    if options.case == Case::Sync {
        return sync(
            row,
            &application,
            &fixture,
            &pipeline,
            &sink,
            collector.as_deref().context("Missing sync collector")?,
            options.producer_cpus.first().copied(),
        );
    }

    if options.case.is_dag() {
        return dag_workload::run(
            row,
            &application,
            &fixture,
            options,
            &pipeline,
            &sink,
            collector.as_deref(),
        );
    }
    if options.case.is_tx_diagnostic() {
        return tx_workload::run(
            row,
            &application,
            &fixture,
            options,
            &pipeline,
            &sink,
            collector.as_deref(),
        );
    }
    let mut traffic = Traffic::prepare(&fixture, options)?;
    let planned_offered = traffic.warmup.len() + traffic.measured.len();
    row["input_backing_payload_bytes"] = json!(traffic.backing_bytes);
    row["fixture_keccak256"] = json!(format!("{:#x}", traffic.digest));
    let ingress = (0..options.producers)
        .map(|index| pipeline.add_peer(node(index as u8 + 1)))
        .collect::<Result<Vec<_>>>()?;
    let targets = (0..options.sinks)
        .map(|index| {
            pipeline
                .add_peer(node(index as u8 + 16))
                .map(|ingress| ingress.peer().clone())
        })
        .collect::<Result<Vec<_>>>()?;
    let baseline = pipeline.barrier(false)?;
    ensure!(
        baseline.queued == 0 && baseline.outstanding_slots == 0 && baseline.outstanding_bytes == 0,
        "Setup left active packet reservations"
    );
    ensure!(
        pipeline.take_observations()?.is_empty(),
        "Unexpected observations during setup"
    );
    sink.reset();

    let claimed = AtomicU64::new(baseline.dispatched);
    let mut warmup = if traffic.warmup.is_empty() {
        None
    } else {
        Some(offer(
            &pipeline,
            &ingress,
            std::mem::take(&mut traffic.warmup),
            options,
            &claimed,
        )?)
    };
    let measured_floor = if matches!(options.case, Case::Fresh | Case::Paced) {
        Some(pipeline.barrier(false)?)
    } else {
        None
    };
    let mut measured = offer(
        &pipeline,
        &ingress,
        std::mem::take(&mut traffic.measured),
        options,
        &claimed,
    )?;
    let after_offers = pipeline.take_observations()?;
    let admission = pipeline.barrier(false)?;
    let at_admission = pipeline.take_observations()?;
    let required_gossip_passes = traffic.transactions.len().div_ceil(500);
    let delivery = pipeline.barrier_with_gossip(required_gossip_passes)?;
    let snapshot = sink.snapshot();
    ensure!(
        pipeline.take_observations()?.is_empty(),
        "Delivery created new domain observations"
    );
    let collector_snapshot = collector.as_ref().map(|collector| collector.snapshot());
    let transaction_hashes = traffic.members.keys().copied().collect::<BTreeSet<_>>();
    let dag_transaction_hashes = traffic
        .dag_transactions
        .iter()
        .map(|member| keccak256(member))
        .collect::<BTreeSet<_>>();
    let received_members = known_by_targets(&pipeline, &targets, &transaction_hashes)?;
    let transaction_members_sent_to_sinks = targets
        .iter()
        .filter_map(|target| {
            snapshot
                .by_destination_kind
                .get(&((target.node, target.session.0), TRANSACTION.into()))
        })
        .map(|counts| counts.transaction_members)
        .sum::<u64>();
    ensure!(
        received_members == transaction_members_sent_to_sinks,
        "Accepted transaction gossip membership differs from peer-known acknowledgments"
    );
    let received_dag_members = known_by_targets(&pipeline, &targets, &dag_transaction_hashes)?;

    let start = warmup
        .as_ref()
        .map_or(measured.start, |warmup| warmup.start);
    let offer_end = measured.end().end;
    let admission_ns = since(start, admission.at);
    let delivery_ns = since(start, delivery.at);
    let dispatched = admission.dispatched - baseline.dispatched;
    let errors = admission.dispatch_errors - baseline.dispatch_errors;
    let gossip_passes = delivery.gossip_passes - baseline.gossip_passes;
    let cpu = admission
        .scheduler_cpu_ns
        .zip(baseline.scheduler_cpu_ns)
        .map(|(after, before)| after - before);
    let delivery_cpu = delivery
        .scheduler_cpu_ns
        .zip(admission.scheduler_cpu_ns)
        .map(|(after, before)| after - before);
    let phases = warmup.iter().chain([&measured]);
    let mut total = Admission::default();
    let mut by_kind: [Admission; PACKET_KINDS] = Default::default();
    for phase in phases {
        total.add(&phase.aggregate());
        for producer in &phase.producers {
            for (total, count) in by_kind.iter_mut().zip(&producer.by_kind) {
                total.add(count);
            }
        }
    }
    ensure!(
        total.offered == planned_offered as u64,
        "Some planned packets were not offered"
    );
    ensure!(
        total.offered == total.queued + total.rejected() + total.ignored,
        "Ingress totals disagree"
    );
    ensure!(
        total.queued == dispatched && delivery.dispatched == admission.dispatched,
        "Dispatch count differs from queue admission"
    );
    ensure!(
        admission.queued == 0
            && admission.outstanding_slots == 0
            && admission.outstanding_bytes == 0
            && delivery.queued == 0
            && delivery.outstanding_slots == 0
            && delivery.outstanding_bytes == 0,
        "Packet reservations remain after the checkpoint"
    );
    ensure!(
        gossip_passes > 0,
        "Delivery omitted production transaction gossip"
    );
    ensure!(
        errors == 0 && snapshot.total.failed == 0,
        "Unexpected dispatch or memory writer failure"
    );
    ensure!(total.ignored == 0, "The fixture sent a priority marker");
    let loss = verification::packet_loss(&baseline, &admission, &total);
    ensure!(
        options.allow_overload || !loss,
        "Lossless ingress rejected or dropped packets: {:?}",
        total.rejected
    );
    if ingress.len() == 1 && !loss {
        let source = ingress[0].peer();
        ensure!(
            !snapshot
                .by_destination_kind
                .contains_key(&((source.node, source.session.0), TRANSACTION.into()))
                && known_by_targets(&pipeline, std::slice::from_ref(source), &transaction_hashes)?
                    == transaction_hashes.len() as u64,
            "Transaction source knowledge differs from the fixture"
        );
    }
    results::add_cost_reports(&mut row, &pipeline)?;
    pipeline.stop();

    let expected = transaction_hashes;
    let before_warmup = warmup
        .iter_mut()
        .flat_map(|phase| std::mem::take(&mut phase.observations_before_start))
        .collect::<Vec<_>>();
    ensure!(
        before_warmup.is_empty(),
        "Unexpected observations before warmup"
    );
    let mut observed_members = BTreeSet::new();
    let mut observed_dags = 0;
    let mut observed_measured_members = 0;
    let mut observed_warmup_members = 0;
    let during_offers = warmup
        .iter_mut()
        .chain([&mut measured])
        .flat_map(|phase| phase.producers.iter_mut())
        .flat_map(|producer| std::mem::take(&mut producer.observations))
        .collect::<Vec<_>>();
    let cut_counts = [
        transaction_observations(&measured.observations_before_start),
        transaction_observations(&after_offers),
        transaction_observations(&at_admission),
        transaction_observations(&during_offers),
    ];
    for observation in std::mem::take(&mut measured.observations_before_start)
        .into_iter()
        .chain(after_offers)
        .chain(at_admission)
        .chain(during_offers)
    {
        match observation {
            NetworkObservation::Transaction(hash) => {
                let hash = H256(hash);
                ensure!(
                    expected.contains(&hash) && observed_members.insert(hash),
                    "Unexpected or duplicate transaction observation {hash:#x}"
                );
                if traffic.members[&hash].warmup {
                    observed_warmup_members += 1;
                } else {
                    observed_measured_members += 1;
                }
            }
            NetworkObservation::Dag(bytes) => {
                ensure!(
                    traffic.dag.block_rlp == bytes && keccak256(&bytes) == traffic.dag.hash,
                    "DAG observation changed canonical bytes"
                );
                observed_dags += 1;
            }
        }
    }
    ensure!(observed_dags <= 1, "Duplicate DAG observations");
    let published = application
        .query_client()
        .consensus_live_status()?
        .finalized_chain_size;
    ensure!(published == 0, "Unexpected finalized period");
    let application_query = application.query_client();
    let mut observed_dag_members = 0;
    for member in &traffic.dag_transactions {
        if application_query.live_transaction_is_known(keccak256(member).0)? {
            observed_dag_members += 1;
        }
    }
    let sources = ingress
        .iter()
        .map(BenchmarkIngress::peer)
        .collect::<Vec<_>>();
    let counts = validate_outputs(
        &snapshot,
        &traffic,
        &targets,
        &sources,
        options,
        gossip_passes,
        loss,
    )?;
    let known_members = observed_members.len() as u64;
    let desired_members = traffic.transactions.len() as u64;
    if !loss {
        ensure!(
            observed_members == expected && observed_dags == 1,
            "Missing transaction or DAG observations"
        );
        ensure!(
            observed_dag_members == traffic.dag_transactions.len() as u64,
            "Missing transaction-bearing DAG members"
        );
        ensure!(
            received_members == desired_members * targets.len() as u64
                && received_dag_members == observed_dag_members * targets.len() as u64,
            "Delivery left transaction peer-known marks unset"
        );
    } else {
        ensure!(
            received_members <= known_members * targets.len() as u64,
            "Sink acknowledged an unobserved transaction"
        );
    }
    let terminal_outcomes = check_terminal_outcomes(&baseline, &admission, &by_kind, loss)?;
    let members = cohort::member_outcomes(&baseline, &admission);
    let tx_queued = by_kind[usize::from(u8::from(TRANSACTION))].queued * BATCH_SIZE as u64;
    let stale_transaction_packets = admission
        .terminal_outcomes
        .terminal(TRANSACTION, PacketOutcome::DispatchSession)
        - baseline
            .terminal_outcomes
            .terminal(TRANSACTION, PacketOutcome::DispatchSession);
    check_member_counts(
        members,
        known_members,
        tx_queued,
        stale_transaction_packets * BATCH_SIZE as u64,
        loss,
    )?;
    let measured_members = measured_floor
        .as_ref()
        .map(|floor| cohort::member_outcomes(floor, &admission));
    let measured_members_offered = measured
        .producers
        .iter()
        .map(|producer| producer.by_kind[usize::from(u8::from(TRANSACTION))].offered)
        .sum::<u64>()
        * BATCH_SIZE as u64;
    if fresh {
        let measured_members = measured_members.context("Missing fresh measurement checkpoint")?;
        ensure!(
            measured_members.0 == observed_measured_members
                && members.0 - measured_members.0 == observed_warmup_members
                && measured_members.0 * 10 >= measured_members_offered * 9,
            "Fresh cohorts differ from observations or the measured fresh share is below 90%"
        );
    }
    if let Some(ref collector) = collector_snapshot {
        check_outcomes(collector, &by_kind, loss)?;
    }

    let mut first_offered = BTreeMap::new();
    for phase in warmup.iter().chain([&measured]) {
        for producer in &phase.producers {
            for &(key, at) in &producer.offered_at {
                first_offered
                    .entry(key)
                    .and_modify(|first: &mut Instant| *first = (*first).min(at))
                    .or_insert(at);
            }
        }
    }
    let delivery_tails = delivery_tails(&snapshot, &traffic, &targets, &first_offered)?;
    row["warmup"] = warmup.as_mut().map(Phase::report).unwrap_or(Value::Null);
    row["offered_load_window"] = measured.report();
    let carryover = warmup.as_ref().map_or(0, |phase| {
        phase.aggregate().queued + baseline.dispatched - measured.before_completed
    });
    row["offered_load_window"]["warmup_packets_in_flight_at_start"] = json!(carryover);
    row["offered_load_window"]["packets_in_flight_at_end"] =
        json!(measured.aggregate().queued + carryover - measured.completions());
    if let Some(floor) = measured_floor {
        row["measured_admission_cohort"] = cohort::report(
            &measured,
            &floor,
            &admission,
            measured_members_offered,
            options,
        )?;
    }
    let terminal = dispatched + total.rejected() + total.ignored;
    row["completion"] = json!({
        "offer_elapsed_including_warmup_ns": since(start, offer_end),
        "admission_elapsed_ns": admission_ns,
        "delivery_elapsed_ns": delivery_ns,
        "drain_after_last_offer_ns": since(offer_end, admission.at),
        "delivery_after_admission_ns": since(admission.at, delivery.at),
        "ingress": total.report(admission_ns),
        "ingress_by_wire_kind": by_kind.iter().enumerate().filter(|(_, counts)| counts.offered != 0).map(|(kind, counts)| (kind, counts.report(admission_ns))).collect::<BTreeMap<_, _>>(),
        "terminal_packets": terminal,
        "terminal_packets_per_second": rate(terminal, admission_ns),
        "dispatched_packets": dispatched,
        "terminal_outcomes_by_wire_kind": terminal_outcomes,
        "dispatch_errors": errors,
        "packet_loss": loss,
        "dispatched_packets_per_second": rate(dispatched, admission_ns),
        "scheduler_thread_admission_cpu_ns": cpu,
        "scheduler_thread_delivery_cpu_ns": delivery_cpu,
        "scheduler_cpu_ns_per_dispatched_packet": per_item(cpu, dispatched),
        "scheduler_cpu_ns_per_unique_transaction_admission": per_item(cpu, known_members + observed_dag_members),
        "gossip_passes": gossip_passes,
        "gossip_wall_ns": delivery.gossip_ns - baseline.gossip_ns,
        "gossip_thread_cpu_ns": delivery.gossip_cpu_ns - baseline.gossip_cpu_ns,
        "queued_packets": delivery.queued,
        "outstanding_packet_slots": delivery.outstanding_slots,
        "outstanding_payload_bytes": delivery.outstanding_bytes,
    });
    row["useful_work"] = json!({
        "offered_transaction_packet_members": by_kind[usize::from(u8::from(TRANSACTION))].offered * BATCH_SIZE as u64,
        "fixture_distinct_transaction_packet_members": desired_members,
        "new_transaction_packet_members": known_members,
        "known_transaction_packet_members": members.1,
        "other_transaction_packet_members": members.2,
        "fresh_fixture_warmup_members_observed": fresh.then_some(observed_warmup_members),
        "fresh_fixture_measured_members_observed": fresh.then_some(observed_measured_members),
        "signing_accounts": cohort::signing_accounts(&traffic),
        "transaction_observations_by_read": {
            "before_measured_offer": cut_counts[0],
            "after_measured_producers_joined": cut_counts[1],
            "after_admission_barrier": cut_counts[2],
            "during_producer_offers": cut_counts[3],
        },
        "new_transaction_packet_members_per_second": rate(known_members, admission_ns),
        "known_transaction_bearing_dag_members": observed_dag_members,
        "committed_dag_blocks": observed_dags,
        "acknowledged_transaction_members_at_sinks": received_members,
        "acknowledged_dag_transaction_members_at_sinks": received_dag_members,
        "finalized_period": published,
        "send_counts": counts,
        "delivery_latency": delivery_tails,
    });
    row["memory_sink"] = results::sink(&snapshot, start);
    row["packet_collector"] = collector_snapshot
        .map(results::collector)
        .unwrap_or(Value::Null);
    if options.collector {
        row["dispatch_cost_by_wire_kind"] = results::dispatch_cost(&baseline, &admission);
    }
    Ok(row)
}

fn node(id: u8) -> NodeId {
    let key = SigningKey::from_slice(&[id; 32]).expect("valid fixture secret");
    let point = key.verifying_key().to_sec1_point(false);
    NodeId::new(point.as_bytes()[1..].try_into().expect("64-byte node ID"))
}
