use crate::dag_transaction_service::ApplicationBackend;
use crate::ffi::{rustaxa_ffi, BridgeConsensusApplication};

/// Executes the sole production storage-admin task on the native application root.
///
/// The request contains exclusive logical cutoffs only. Rust owns validation, index selection, the complete atomic
/// batch, and idempotent retry semantics; no column, iterator, batch, or storage lifetime crosses CXX.
pub fn consensus_application_prune_light_history(
    runtime: &BridgeConsensusApplication,
    request: rustaxa_ffi::LightHistoryPruneRequest,
) -> Result<rustaxa_ffi::LightHistoryPruneReport, anyhow::Error> {
    let request = rustaxa_storage::LightHistoryPruneRequest {
        end_period_exclusive: request.end_period_exclusive,
        first_retained_dag_level: request.first_retained_dag_level,
        live_cleanup: request.live_cleanup,
        non_block_periods_to_keep: request.non_block_periods_to_keep,
    };
    let report = match &runtime.0 {
        #[cfg(feature = "production_integration_test")]
        ApplicationBackend::Historical(owner) => owner.prune_light_history(request),
        ApplicationBackend::Production(owner) => owner.admin_client().prune_light_history(request),
    }?;
    Ok(rustaxa_ffi::LightHistoryPruneReport {
        changed: report.changed,
        end_period_exclusive: report.end_period_exclusive,
        first_retained_dag_level: report.first_retained_dag_level,
        rebuilt_secondary_indexes: report.rebuilt_secondary_indexes,
    })
}
