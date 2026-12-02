//! Elapsed time and outcomes from the production execution owner.

use rustaxa_types::metrics::DurationHistogram;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// Process-lifetime execution and storage measurements from one application.
#[derive(Clone, Debug)]
pub struct ExecutionMetricsSnapshot {
    pub period_execution: DurationHistogram,
    pub storage_commit: DurationHistogram,
    pub storage_committed: u64,
    pub storage_failed: u64,
    pub storage_stale: u64,
    pub storage_recovery_duration: Duration,
    pub storage_recovery_restored_period: u64,
}

pub(super) enum PublicationOutcome {
    Committed,
    Failed,
    Stale,
}

pub(super) struct ExecutionMetrics(Mutex<ExecutionMetricsSnapshot>);

impl ExecutionMetrics {
    pub(super) fn new(recovery_duration: Duration, restored_period: u64) -> Self {
        Self(Mutex::new(ExecutionMetricsSnapshot {
            period_execution: DurationHistogram::default(),
            storage_commit: DurationHistogram::default(),
            storage_committed: 0,
            storage_failed: 0,
            storage_stale: 0,
            storage_recovery_duration: recovery_duration,
            storage_recovery_restored_period: restored_period,
        }))
    }

    pub(super) fn snapshot(&self) -> ExecutionMetricsSnapshot {
        self.lock().clone()
    }

    pub(super) fn observe_execution(&self, elapsed: Duration) {
        self.lock().period_execution.observe(elapsed);
    }

    pub(super) fn observe_publication(&self, outcome: PublicationOutcome, elapsed: Duration) {
        let mut snapshot = self.lock();
        match outcome {
            PublicationOutcome::Committed => snapshot.storage_committed += 1,
            PublicationOutcome::Failed => snapshot.storage_failed += 1,
            PublicationOutcome::Stale => {
                snapshot.storage_stale += 1;
                return;
            }
        }
        snapshot.storage_commit.observe(elapsed);
    }

    fn lock(&self) -> MutexGuard<'_, ExecutionMetricsSnapshot> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
