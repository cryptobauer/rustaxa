use std::collections::BTreeMap;

use anyhow::Result;
use rustaxa_execution::production_owner::socket_host::NetworkObservation;
use serde_json::{Value, json};

use super::{
    Admission, Options, Phase, PipelineCheckpoint, Traffic, per_item, rate, since,
    verification::check_terminal_outcomes,
};

pub(super) fn member_outcomes(
    before: &PipelineCheckpoint,
    after: &PipelineCheckpoint,
) -> (u64, u64, u64) {
    let after = after.transaction_members;
    let before = before.transaction_members;
    (
        after.new - before.new,
        after.known - before.known,
        after.other - before.other,
    )
}

pub(super) fn report(
    phase: &Phase,
    before: &PipelineCheckpoint,
    admission: &PipelineCheckpoint,
    offered_members: u64,
    options: &Options,
) -> Result<Value> {
    let window_ns = since(phase.start, admission.at);
    let scheduler_cpu = admission
        .scheduler_cpu_ns
        .zip(before.scheduler_cpu_ns)
        .map(|(after, before)| after - before);
    let producer_cpu = phase.cpu_ns();
    let processing_cpu = scheduler_cpu
        .zip(producer_cpu)
        .map(|(scheduler, producers)| scheduler + producers);
    let (new, known, other) = member_outcomes(before, admission);
    let mut counts = std::array::from_fn(|_| Admission::default());
    for producer in &phase.producers {
        for (total, partial) in counts.iter_mut().zip(&producer.by_kind) {
            total.add(partial);
        }
    }
    Ok(json!({
        "terminal_outcomes_by_wire_kind": check_terminal_outcomes(before, admission, &counts, options.allow_overload)?,
        "elapsed_including_drain_ns": window_ns,
        "dispatch_completions_including_drain": admission.dispatched - before.dispatched,
        "offered_transaction_members": offered_members,
        "new_transaction_members": new,
        "known_transaction_members": known,
        "other_transaction_members": other,
        "new_transaction_members_per_second": rate(new, window_ns),
        "new_transaction_members_per_offered_member": per_item(Some(new), offered_members),
        "scheduler_thread_cpu_ns": scheduler_cpu,
        "producer_thread_cpu_ns": producer_cpu,
        "processing_thread_cpu_ns": processing_cpu,
        "processing_cpu_ns_per_new_transaction_member": per_item(processing_cpu, new),
    }))
}

pub(super) fn signing_accounts(traffic: &Traffic) -> Value {
    let distribution = |warmup| {
        let mut senders = BTreeMap::<usize, u64>::new();
        let mut maximum_nonce = None;
        for member in traffic
            .members
            .values()
            .filter(|member| member.warmup == warmup)
        {
            *senders.entry(member.sender).or_default() += 1;
            maximum_nonce = maximum_nonce.max(Some(member.nonce));
        }
        let mut counts = BTreeMap::<u64, u64>::new();
        for nonce_count in senders.values() {
            *counts.entry(*nonce_count).or_default() += 1;
        }
        json!({
            "account_count": senders.len(),
            "accounts_by_distinct_transaction_count": counts,
            "maximum_nonce": maximum_nonce,
        })
    };
    json!({
        "measured_fixture": distribution(false),
        "disjoint_warmup_fixture": distribution(true),
    })
}

pub(super) fn transaction_observations(observations: &[NetworkObservation]) -> usize {
    observations
        .iter()
        .filter(|observation| matches!(observation, NetworkObservation::Transaction(_)))
        .count()
}
