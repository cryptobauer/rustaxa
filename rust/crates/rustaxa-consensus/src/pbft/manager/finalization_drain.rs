//! Drains Rust-owned finalization actions until an external effect is needed.

use super::*;

impl PbftManagerGuard<'_> {
    /// Drains every consecutive PBFT-manager-owned finalization action.
    ///
    /// This task owns PBFT-chain publication, dynamic-lambda persistence and
    /// live publication, executed-status persistence/live publication, anchor
    /// cache clearing, validation, and cursor reporting. It stops before DAG,
    /// transaction, sortition, vote, FinalChain/EVM, pillar, period-advance, or
    /// network work. Storage commits precede corresponding live-state updates,
    /// and manager-before-chain lock order is preserved.
    ///
    /// Missing plans and storage/chain failures return `Err`. A missing runtime
    /// session preserves the executor contract by returning an `ActionMismatch`
    /// step. Deterministic storage or live-state rejections are reported to the
    /// runtime and returned as a terminal drain outcome with a stable high-level
    /// error label.
    pub fn drain_finalization_owned_actions(&mut self) -> Result<PbftFinalizationOwnedActionDrain> {
        use crate::pbft::finalization::{
            PbftFinalizationRuntimeAction, PbftFinalizationRuntimeActionResult,
            PbftFinalizationRuntimeStatus, PbftFinalizationStorageWriteStage,
            apply_pbft_finalization_storage_writes, next_pbft_finalization_runtime_action,
            report_pbft_finalization_runtime_action,
            validate_pbft_finalization_live_mutation_report,
        };

        const DYNAMIC_LAMBDA_STAGE: u8 = 1;
        const EXECUTED_STATUS_STAGE: u8 = 2;

        let plan = self
            .finalization_runtime_plan
            .clone()
            .ok_or_else(|| anyhow!("PBFT_FINALIZE_RUNTIME_PLAN_NOT_STARTED"))?;
        let write_set = plan.storage_write_intent.clone();
        let mut cleared_anchor_dag_cache = false;
        let mut has_snapshot = false;

        loop {
            let Some(session) = self.finalization_runtime_session.as_ref() else {
                return Ok(owned_finalization_drain_outcome(
                    cleared_anchor_dag_cache,
                    has_snapshot,
                    crate::pbft::finalization::PbftFinalizationRuntimeStep {
                        runtime_status: PbftFinalizationRuntimeStatus::ActionMismatch,
                        has_action: false,
                        action: None,
                        action_index: 0,
                        complete: false,
                        error_code: "PBFT_FINALIZE_RUNTIME_SESSION_NOT_STARTED".to_string(),
                    },
                    "",
                ));
            };
            let current_step = next_pbft_finalization_runtime_action(session);
            if current_step.runtime_status != PbftFinalizationRuntimeStatus::Active
                || !current_step.has_action
            {
                return Ok(owned_finalization_drain_outcome(
                    cleared_anchor_dag_cache,
                    has_snapshot,
                    current_step,
                    "",
                ));
            }
            let action = current_step
                .action
                .expect("active finalization step must carry an action");

            let (success, status, error_code, rejection_code) = match action {
                PbftFinalizationRuntimeAction::UpdatePbftChain => {
                    let mut chain = self.chain.write().expect("PBFT chain lock poisoned");
                    let head = chain
                        .state
                        .project_update(write_set.pbft_block_hash, write_set.anchor_hash)?;
                    let validation = validate_pbft_finalization_live_mutation_report(
                        &plan,
                        crate::pbft::finalization::PbftFinalizationLiveMutationReport {
                            pbft_chain_size: head.size,
                            pbft_chain_head_hash: head.last_pbft_block_hash,
                            pbft_chain_last_anchor_hash: head.last_non_null_pbft_dag_anchor_hash,
                            ..base_owned_finalization_live_report(action, &write_set)
                        },
                    );
                    if validation.accepted {
                        chain
                            .state
                            .update(write_set.pbft_block_hash, write_set.anchor_hash)?;
                    }
                    (
                        validation.accepted,
                        validation.status.as_u8(),
                        validation.error_code,
                        "PBFT_FINALIZE_CHAIN_LIVE_REJECTED",
                    )
                }
                PbftFinalizationRuntimeAction::ApplyDynamicLambda => {
                    let apply_result = apply_pbft_finalization_storage_writes(
                        self.storage.as_ref(),
                        &write_set,
                        vec![PbftFinalizationStorageWriteStage {
                            stage: DYNAMIC_LAMBDA_STAGE,
                            rounds_count_dynamic_lambda: write_set.rounds_count_dynamic_lambda,
                            dynamic_lambda: write_set.dynamic_lambda,
                            ..Default::default()
                        }],
                        false,
                    )?;
                    if !apply_result.status.is_success() {
                        (
                            false,
                            apply_result.status.as_u8(),
                            apply_result.error_code,
                            "PBFT_FINALIZE_DYNAMIC_LAMBDA_STORAGE_REJECTED",
                        )
                    } else {
                        self.state.apply_committed_dynamic_lambda(
                            write_set.rounds_count_dynamic_lambda,
                            write_set.dynamic_lambda,
                        );
                        has_snapshot = true;
                        let snapshot = self.state.snapshot();
                        let validation = validate_pbft_finalization_live_mutation_report(
                            &plan,
                            crate::pbft::finalization::PbftFinalizationLiveMutationReport {
                                rounds_count_dynamic_lambda: snapshot.rounds_count_dynamic_lambda,
                                dynamic_lambda: snapshot.dynamic_lambda_ms,
                                ..base_owned_finalization_live_report(action, &write_set)
                            },
                        );
                        (
                            validation.accepted,
                            if validation.accepted {
                                apply_result.status.as_u8()
                            } else {
                                validation.status.as_u8()
                            },
                            validation.error_code,
                            "PBFT_FINALIZE_DYNAMIC_LAMBDA_LIVE_REJECTED",
                        )
                    }
                }
                PbftFinalizationRuntimeAction::PersistExecutedStatus => {
                    let apply_result = apply_pbft_finalization_storage_writes(
                        self.storage.as_ref(),
                        &write_set,
                        vec![PbftFinalizationStorageWriteStage {
                            stage: EXECUTED_STATUS_STAGE,
                            ..Default::default()
                        }],
                        false,
                    )?;
                    (
                        apply_result.status.is_success(),
                        apply_result.status.as_u8(),
                        apply_result.error_code,
                        "PBFT_FINALIZE_EXECUTED_STATUS_STORAGE_REJECTED",
                    )
                }
                PbftFinalizationRuntimeAction::SetExecutedFlag => {
                    self.state.apply_committed_finalization_executed_status(
                        write_set.executed_pbft_status,
                    );
                    has_snapshot = true;
                    let validation = validate_pbft_finalization_live_mutation_report(
                        &plan,
                        crate::pbft::finalization::PbftFinalizationLiveMutationReport {
                            executed_pbft_block: self.state.snapshot().executed_pbft_block,
                            ..base_owned_finalization_live_report(action, &write_set)
                        },
                    );
                    (
                        validation.accepted,
                        validation.status.as_u8(),
                        validation.error_code,
                        "PBFT_FINALIZE_EXECUTED_FLAG_LIVE_REJECTED",
                    )
                }
                PbftFinalizationRuntimeAction::ClearAnchorDagCache => {
                    self.state.clear_cached_anchor_dag_order();
                    has_snapshot = true;
                    let validation = validate_pbft_finalization_live_mutation_report(
                        &plan,
                        crate::pbft::finalization::PbftFinalizationLiveMutationReport {
                            anchor_dag_cache_count: self.state.cached_anchor_dag_order_count(),
                            ..base_owned_finalization_live_report(action, &write_set)
                        },
                    );
                    if validation.accepted {
                        cleared_anchor_dag_cache = true;
                    }
                    (
                        validation.accepted,
                        validation.status.as_u8(),
                        validation.error_code,
                        "PBFT_FINALIZE_ANCHOR_DAG_CACHE_LIVE_REJECTED",
                    )
                }
                _ => {
                    return Ok(owned_finalization_drain_outcome(
                        cleared_anchor_dag_cache,
                        has_snapshot,
                        current_step,
                        "",
                    ));
                }
            };

            let session = self
                .finalization_runtime_session
                .as_mut()
                .expect("finalization session checked above");
            *session = report_pbft_finalization_runtime_action(
                session.clone(),
                PbftFinalizationRuntimeActionResult {
                    action,
                    success,
                    status,
                    error_code,
                },
            );
            let next_step = next_pbft_finalization_runtime_action(session);
            if !success {
                return Ok(owned_finalization_drain_outcome(
                    cleared_anchor_dag_cache,
                    has_snapshot,
                    next_step,
                    rejection_code,
                ));
            }
        }
    }
}
