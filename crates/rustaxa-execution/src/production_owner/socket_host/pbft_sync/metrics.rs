//! Records terminal PBFT sync batches and retries accepted by the native owner.

use rustaxa_types::metrics::DurationHistogram;

/// Terminal result of one PBFT sync batch request.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SyncBatchOutcome {
    Queued,
    Completed,
    Rejected,
    IngressFailed,
    TransportFailed,
    TimedOut,
    Disconnected,
    RetryExhausted,
}

impl SyncBatchOutcome {
    pub const ALL: [Self; 8] = [
        Self::Queued,
        Self::Completed,
        Self::Rejected,
        Self::IngressFailed,
        Self::TransportFailed,
        Self::TimedOut,
        Self::Disconnected,
        Self::RetryExhausted,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Completed => "completed",
            Self::Rejected => "rejected",
            Self::IngressFailed => "ingress_failed",
            Self::TransportFailed => "transport_failed",
            Self::TimedOut => "timed_out",
            Self::Disconnected => "disconnected",
            Self::RetryExhausted => "retry_exhausted",
        }
    }
}

/// Reason for retrying a PBFT sync continuation on the timer lane.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SyncRetryReason {
    FinalizationQueueNotEmpty,
    FinalizationQueueBacklog,
}

impl SyncRetryReason {
    pub const ALL: [Self; 2] = [
        Self::FinalizationQueueNotEmpty,
        Self::FinalizationQueueBacklog,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FinalizationQueueNotEmpty => "finalization_queue_not_empty",
            Self::FinalizationQueueBacklog => "finalization_queue_backlog",
        }
    }
}

/// Process-lifetime PBFT sync measurements indexed by their respective `ALL` arrays.
#[derive(Clone, Debug, Default)]
pub struct SyncMetricsSnapshot {
    pub batches: [u64; SyncBatchOutcome::ALL.len()],
    pub retries: [u64; SyncRetryReason::ALL.len()],
    pub batch_duration: DurationHistogram,
}

impl SyncMetricsSnapshot {
    pub(super) fn record_batch(&mut self, outcome: SyncBatchOutcome, elapsed: std::time::Duration) {
        self.batches[outcome as usize] += 1;
        self.batch_duration.observe(elapsed);
    }

    pub(super) fn record_retry(&mut self, reason: SyncRetryReason) {
        self.retries[reason as usize] += 1;
    }
}
