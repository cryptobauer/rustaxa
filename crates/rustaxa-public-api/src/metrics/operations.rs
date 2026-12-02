//! Execution, storage, and sync outcome snapshots.

use std::fmt::Write;

use rustaxa_execution::production_owner::ExecutionMetricsSnapshot;
use rustaxa_execution::production_owner::socket_host::{
    SyncBatchOutcome, SyncMetricsSnapshot, SyncRetryReason,
};

use super::exposition::{write_family, write_gauge, write_histogram};

#[derive(Clone, Default)]
pub(super) struct Operations {
    pub(super) execution: Option<ExecutionMetricsSnapshot>,
    pub(super) sync: Option<SyncMetricsSnapshot>,
}

pub(super) fn write(text: &mut String, operations: Operations) {
    if let Some(execution) = operations.execution {
        write_execution(text, execution);
    }
    if let Some(sync) = operations.sync {
        write_sync(text, sync);
    }
}

fn write_execution(text: &mut String, execution: ExecutionMetricsSnapshot) {
    let period = "rustaxa_period_execution_duration_seconds";
    write_family(
        text,
        period,
        "Elapsed time for successful period execution preparation",
        "histogram",
    );
    write_histogram(text, period, "", &execution.period_execution);

    let commit = "rustaxa_storage_commit_duration_seconds";
    write_family(
        text,
        commit,
        "Elapsed time for storage publication attempts that reach success or a non-stale failure",
        "histogram",
    );
    write_histogram(text, commit, "", &execution.storage_commit);
    write_outcomes(
        text,
        "rustaxa_storage_commits_total",
        "Terminal storage publication attempts by outcome",
        "outcome",
        [
            ("committed", execution.storage_committed),
            ("failed", execution.storage_failed),
            ("stale", execution.storage_stale),
        ],
    );

    write_gauge(
        text,
        "rustaxa_storage_recovery_duration_seconds",
        "Elapsed time to open and recover the validator stores at startup",
        execution.storage_recovery_duration.as_secs_f64(),
    );
    write_gauge(
        text,
        "rustaxa_storage_recovery_restored_period",
        "Durable finalized PBFT period restored at startup",
        execution.storage_recovery_restored_period,
    );
}

fn write_sync(text: &mut String, sync: SyncMetricsSnapshot) {
    write_outcomes(
        text,
        "rustaxa_sync_batches_total",
        "PBFT sync batch requests that reached a terminal outcome",
        "outcome",
        SyncBatchOutcome::ALL
            .map(SyncBatchOutcome::as_str)
            .into_iter()
            .zip(sync.batches),
    );
    write_outcomes(
        text,
        "rustaxa_sync_retries_total",
        "PBFT sync continuation retries accepted by the native owner",
        "reason",
        SyncRetryReason::ALL
            .map(SyncRetryReason::as_str)
            .into_iter()
            .zip(sync.retries),
    );
    let batch = "rustaxa_sync_batch_duration_seconds";
    write_family(
        text,
        batch,
        "Elapsed time from PBFT sync batch request to terminal outcome",
        "histogram",
    );
    write_histogram(text, batch, "", &sync.batch_duration);
}

pub(super) fn write_outcomes(
    text: &mut String,
    name: &str,
    help: &str,
    label: &str,
    outcomes: impl IntoIterator<Item = (&'static str, u64)>,
) {
    write_family(text, name, help, "counter");
    for (value, count) in outcomes {
        writeln!(text, "{name}{{{label}=\"{value}\"}} {count}").unwrap();
    }
}
