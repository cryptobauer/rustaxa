//! Measures native DAG ingress stages and work counts on the scheduler.

use std::collections::BTreeMap;

use rustaxa_consensus::{DagIngressDecision, DagIngressStage, DagIngressTrace};

use super::thread_cpu_ns;

const STAGES: [&str; 13] = [
    "packet_decode",
    "sync_transaction_validation",
    "sync_transaction_selection",
    "block_decode",
    "precheck",
    "transaction_resolution",
    "proposer_authorization",
    "vdf_verification",
    "gas_checks",
    "durable_publication",
    "publication_prepare",
    "publication_account_nonces",
    "publication_commit",
];

const WORK: [&str; 7] = [
    "prepared_native_transaction_views",
    "attached_payload_resolutions",
    "native_payload_resolutions",
    "publication_account_members",
    "concrete_account_requests",
    "native_transaction_signature_decodes",
    "native_transaction_verified_envelope_hits",
];

#[derive(Clone, Copy, Debug, Default)]
struct StageCost {
    calls: u64,
    cpu_ns: u64,
}

/// Aggregated scheduler CPU time for DAG packet ingress stages.
#[derive(Clone, Debug, Default)]
pub struct DagCostReport {
    outcomes: BTreeMap<&'static str, [StageCost; STAGES.len()]>,
    work: BTreeMap<&'static str, [u64; WORK.len()]>,
}

impl DagCostReport {
    /// Lists the terminal outcomes, stages, operation counts and CPU nanoseconds.
    pub fn rows(&self) -> impl Iterator<Item = (&'static str, &'static str, u64, u64)> + '_ {
        self.outcomes.iter().flat_map(|(&outcome, stages)| {
            STAGES
                .into_iter()
                .zip(stages)
                .filter_map(move |(stage, cost)| {
                    (cost.calls != 0).then_some((outcome, stage, cost.calls, cost.cpu_ns))
                })
        })
    }

    /// Lists runtime counts for each terminal outcome.
    pub fn work_rows(&self) -> impl Iterator<Item = (&'static str, &'static str, u64)> + '_ {
        self.work.iter().flat_map(|(&outcome, counts)| {
            WORK.into_iter()
                .zip(counts)
                .map(move |(work, &count)| (outcome, work, count))
        })
    }

    pub(in crate::production_owner::socket_host) fn record(
        &mut self,
        outcome: &'static str,
        trace: DagCostTrace,
    ) {
        for (total, sample) in self
            .outcomes
            .entry(outcome)
            .or_default()
            .iter_mut()
            .zip(trace.stages)
        {
            total.calls += sample.calls;
            total.cpu_ns += sample.cpu_ns;
        }
        for (total, sample) in self
            .work
            .entry(outcome)
            .or_default()
            .iter_mut()
            .zip(trace.work)
        {
            *total += sample;
        }
    }
}

#[derive(Default)]
pub(in crate::production_owner::socket_host) struct DagCostTrace {
    starts: [Option<u64>; STAGES.len()],
    stages: [StageCost; STAGES.len()],
    work: [u64; WORK.len()],
}

impl DagIngressTrace for DagCostTrace {
    fn start(&mut self, stage: DagIngressStage) -> Option<usize> {
        use DagIngressStage::*;
        let index = match stage {
            PacketDecode => 0,
            SyncTransactionValidation => 1,
            SyncTransactionSelection => 2,
            BlockDecode => 3,
            Precheck => 4,
            TransactionResolution => 5,
            ProposerAuthorization => 6,
            VdfVerification => 7,
            GasChecks => 8,
            DurablePublication => 9,
            PublicationPrepare => 10,
            PublicationAccountNonces => 11,
            PublicationCommit => 12,
        };
        self.starts[index] = thread_cpu_ns();
        Some(index)
    }

    fn observe_transaction_resolution(&mut self, views: usize, attached: usize, native: usize) {
        self.work[0] += views as u64;
        self.work[1] += attached as u64;
        self.work[2] += native as u64;
    }

    fn observe_publication_account_requests(&mut self, members: usize, concrete: usize) {
        self.work[3] += members as u64;
        self.work[4] += concrete as u64;
    }

    fn observe_native_transaction_decode(&mut self, cache_hit: bool) {
        self.work[5 + usize::from(cache_hit)] += 1;
    }

    fn finish(&mut self, stage: usize, _: DagIngressDecision) {
        let cost = &mut self.stages[stage];
        cost.calls += 1;
        if let Some((start, end)) = self.starts[stage].take().zip(thread_cpu_ns()) {
            cost.cpu_ns += end.saturating_sub(start);
        }
    }
}
