//! Records completed local DAG proposals and reads the live graph gauges.

use super::DagTransactionService;
use anyhow::{Context, Result};
use std::sync::atomic::{AtomicU64, Ordering};

/// Completed local DAG attempts that reached the VDF start stage.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DagProposalCounts {
    pub accepted: u64,
    pub rejected: u64,
    pub cancelled: u64,
    pub failed: u64,
}

/// Live graph gauges and local proposal outcomes.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DagMetricsSnapshot {
    pub vertex_count: u64,
    pub max_level: u64,
    pub non_finalized_levels: u64,
    pub proposals: DagProposalCounts,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum DagProposalOutcome {
    Accepted,
    Rejected,
    Cancelled,
    Failed,
}

#[derive(Default)]
pub(super) struct DagProposalCounters {
    accepted: AtomicU64,
    rejected: AtomicU64,
    cancelled: AtomicU64,
    failed: AtomicU64,
}

impl DagProposalCounters {
    fn record(&self, outcome: DagProposalOutcome) {
        let counter = match outcome {
            DagProposalOutcome::Accepted => &self.accepted,
            DagProposalOutcome::Rejected => &self.rejected,
            DagProposalOutcome::Cancelled => &self.cancelled,
            DagProposalOutcome::Failed => &self.failed,
        };
        counter.fetch_add(1, Ordering::Relaxed);
    }

    fn snapshot(&self) -> DagProposalCounts {
        DagProposalCounts {
            accepted: self.accepted.load(Ordering::Relaxed),
            rejected: self.rejected.load(Ordering::Relaxed),
            cancelled: self.cancelled.load(Ordering::Relaxed),
            failed: self.failed.load(Ordering::Relaxed),
        }
    }
}

impl DagTransactionService {
    pub(crate) fn enable_dag_proposal_metrics(&self) {
        self.proposal_metrics
            .get_or_init(DagProposalCounters::default);
    }

    pub(crate) fn record_dag_proposal(&self, outcome: DagProposalOutcome) {
        if let Some(counters) = self.proposal_metrics.get() {
            counters.record(outcome);
        }
    }

    pub(crate) fn dag_metrics(&self) -> Result<DagMetricsSnapshot> {
        let dag = self.lock_dag()?;
        Ok(DagMetricsSnapshot {
            vertex_count: u64::try_from(dag.state.vertex_count())
                .context("DAG_RUNTIME_VERTEX_COUNT_OVERFLOW")?,
            max_level: dag.state.max_level(),
            non_finalized_levels: u64::try_from(dag.state.non_finalized_blocks().len())
                .context("DAG_RUNTIME_LEVEL_COUNT_OVERFLOW")?,
            proposals: self
                .proposal_metrics
                .get()
                .map_or_else(DagProposalCounts::default, DagProposalCounters::snapshot),
        })
    }
}
