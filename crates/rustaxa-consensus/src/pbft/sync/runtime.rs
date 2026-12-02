//! Combines pre-checked period admission with transaction lookup planning.

use super::*;

/// Combined side-effect-free runtime plan for one PBFT sync pass.
///
/// This value couples the deterministic period-admission plan with the
/// deterministic finalized-transaction lookup plan so `processPeriodData()` can
/// consume a single return object in a Rust-enabled orchestration path.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftSyncRuntimePlan {
    /// Runtime-normalized period-admission decision and low-level decision plan.
    pub period_admission: PbftSyncPeriodAdmissionRuntimePlan,
    /// Planned finalized-transaction lookups for DAG references in period data.
    pub transaction_query: PbftSyncTransactionQueryPlan,
}

impl PbftSyncRuntimePlan {
    /// Returns `true` when the caller may accept the period data.
    pub const fn is_accepted(&self) -> bool {
        self.period_admission.is_accepted()
    }

    /// Whether this runtime result should clear the sync queue.
    pub const fn clear_sync_queue(&self) -> bool {
        self.period_admission.clear_sync_queue()
    }

    /// Whether this runtime result should report the sender peer as malicious.
    pub const fn report_malicious_peer(&self) -> bool {
        self.period_admission.report_malicious_peer()
    }

    /// Whether this runtime result should wait for finalization.
    pub const fn wait_for_finalization(&self) -> bool {
        self.period_admission.wait_for_finalization()
    }

    /// Whether this runtime result may accept the period data.
    pub const fn accept_period_data(&self) -> bool {
        self.period_admission.accept_period_data()
    }

    /// True when finalized-transaction lookup work is required.
    pub fn requires_transaction_lookup(&self) -> bool {
        !self.transaction_query.finalized_lookup_hashes.is_empty()
    }

    /// Decompose into the low-level runtime-planner outputs.
    pub fn into_parts(
        self,
    ) -> (
        PbftSyncPeriodAdmissionRuntimePlan,
        PbftSyncTransactionQueryPlan,
    ) {
        (self.period_admission, self.transaction_query)
    }
}

/// Higher-level side-effect-free runtime plan built from the base planner.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftSyncPeriodAdmissionRuntimePlan {
    /// Normalized runtime action for the candidate.
    pub action: PbftSyncAdmissionRuntimeAction,
    /// Full low-level planner output preserved for C++ boundary mapping.
    pub plan: PbftSyncPeriodAdmissionPlan,
}

impl PbftSyncPeriodAdmissionRuntimePlan {
    /// Returns `true` when the caller may accept the period data.
    pub const fn is_accepted(&self) -> bool {
        matches!(self.action, PbftSyncAdmissionRuntimeAction::Accept)
    }

    /// Whether this runtime result should clear the sync queue.
    pub const fn clear_sync_queue(&self) -> bool {
        self.plan.clear_sync_queue
    }

    /// Whether this runtime result should report the sender peer.
    pub const fn report_malicious_peer(&self) -> bool {
        self.plan.report_malicious_peer
    }

    /// Whether this runtime result should wait for finalization.
    pub const fn wait_for_finalization(&self) -> bool {
        self.plan.wait_for_finalization
    }

    /// Whether this runtime result may accept the period data.
    pub const fn accept_period_data(&self) -> bool {
        self.plan.accept_period_data
    }

    /// Expose the underlying low-level plan for bridge conversion.
    pub fn into_plan(self) -> PbftSyncPeriodAdmissionPlan {
        self.plan
    }
}

/// Builds a higher-level runtime plan from deterministic planner output.
pub fn plan_pbft_sync_period_admission_runtime(
    fact: PbftSyncPeriodAdmissionFact,
) -> PbftSyncPeriodAdmissionRuntimePlan {
    let plan = plan_pbft_sync_period_admission(fact);
    PbftSyncPeriodAdmissionRuntimePlan {
        action: plan.decision.into(),
        plan,
    }
}

/// Builds one combined side-effect-free runtime plan for processPeriodData orchestration.
///
/// The return value does not perform I/O or mutation. It only composes:
/// - finalized-transaction lookup planning from raw DAG/period transaction refs
/// - period-admission decision planning from pre-checked admission facts
pub fn plan_pbft_sync_runtime(
    admission_fact: PbftSyncPeriodAdmissionFact,
    transaction_query_fact: PbftSyncTransactionQueryFact,
) -> PbftSyncRuntimePlan {
    PbftSyncRuntimePlan {
        period_admission: plan_pbft_sync_period_admission_runtime(admission_fact),
        transaction_query: plan_pbft_sync_transaction_query(transaction_query_fact),
    }
}
