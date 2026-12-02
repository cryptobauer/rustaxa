//! Validates and publishes the finalized transaction status effect.

use super::*;

impl PbftManagerGuard<'_> {
    /// Applies finalized transaction status and advances its finalization cursor.
    ///
    /// The manager derives the finalized period and canonical transaction bytes
    /// from its accepted plan, calls the native transaction owner while holding
    /// manager-before-transaction lock order, validates the accepted count, and
    /// reports the action through the native runtime. C++ supplies only account
    /// nonce facts read through the retained external EVM query boundary.
    /// Decode, storage, or transaction-state failures are fatal post-storage
    /// invariants and do not advance the cursor.
    pub fn advance_finalization_transaction_status<V: PbftFinalizedTransactionStatusPort>(
        &mut self,
        transactions: &V,
        cursor: u32,
        retention_window: u64,
        account_nonce_facts: Vec<crate::transaction_service::TransactionServiceAccountNonceFact>,
    ) -> Result<crate::pbft::finalization::PbftFinalizationRuntimeStep> {
        use crate::pbft::finalization::{
            PbftFinalizationLiveMutationReport, PbftFinalizationRuntimeAction,
            PbftFinalizationRuntimeActionResult, PbftFinalizationRuntimeStatus,
            PbftFinalizationRuntimeStep, next_pbft_finalization_runtime_action,
            report_pbft_finalization_runtime_action,
            validate_pbft_finalization_live_mutation_report,
        };

        let Some(session) = self.finalization_runtime_session.as_ref() else {
            return Ok(PbftFinalizationRuntimeStep {
                runtime_status: PbftFinalizationRuntimeStatus::ActionMismatch,
                has_action: false,
                action: None,
                action_index: 0,
                complete: false,
                error_code: "PBFT_FINALIZE_RUNTIME_SESSION_NOT_STARTED".to_string(),
            });
        };
        let current_step = next_pbft_finalization_runtime_action(session);
        if current_step.runtime_status != PbftFinalizationRuntimeStatus::Active
            || !current_step.has_action
        {
            return Ok(current_step);
        }
        if cursor != current_step.action_index {
            let session = self
                .finalization_runtime_session
                .as_mut()
                .expect("finalization session checked above");
            session.runtime_status = PbftFinalizationRuntimeStatus::ActionMismatch;
            session.error_code = "PBFT_FINALIZE_RUNTIME_CURSOR_MISMATCH".to_string();
            return Ok(next_pbft_finalization_runtime_action(session));
        }

        let action = current_step
            .action
            .expect("active finalization step must carry an action");
        if action != PbftFinalizationRuntimeAction::UpdateFinalizedTransactions {
            let session = self
                .finalization_runtime_session
                .as_mut()
                .expect("finalization session checked above");
            *session = report_pbft_finalization_runtime_action(
                session.clone(),
                PbftFinalizationRuntimeActionResult {
                    action,
                    success: false,
                    status: PbftFinalizationRuntimeStatus::ActionMismatch.as_u8(),
                    error_code: "PBFT_FINALIZE_RUNTIME_ACTION_MISMATCH".to_string(),
                },
            );
            return Ok(next_pbft_finalization_runtime_action(session));
        }

        let plan = self
            .finalization_runtime_plan
            .clone()
            .ok_or_else(|| anyhow!("PBFT_FINALIZE_RUNTIME_PLAN_NOT_STARTED"))?;
        let report = transactions
            .update_finalized_transactions_from_period_data(
                plan.storage_write_intent.block_period,
                retention_window,
                account_nonce_facts,
                &plan.storage_write_intent.period_data_rlp,
            )
            .map_err(|error| {
                anyhow!("PBFT_FINALIZE_POST_STORAGE_TRANSACTION_STATUS_INVARIANT:{error}")
            })?;
        let validation = validate_pbft_finalization_live_mutation_report(
            &plan,
            PbftFinalizationLiveMutationReport {
                action,
                block_period: plan.storage_write_intent.block_period,
                pbft_block_hash: plan.storage_write_intent.pbft_block_hash,
                anchor_hash: plan.storage_write_intent.anchor_hash,
                dag_finalized_count: 0,
                finalized_transaction_count: report.accepted_count,
                pbft_chain_size: 0,
                pbft_chain_head_hash: H256::zero(),
                pbft_chain_last_anchor_hash: H256::zero(),
                reward_votes_period: 0,
                reward_votes_round: 0,
                reward_votes_block_hash: H256::zero(),
                reward_votes_reset_provenance_valid: false,
                sortition_changed: false,
                sortition_change_period: 0,
                sortition_change_interval_efficiency: 0,
                sortition_change_threshold_upper: 0,
                sortition_current_threshold_upper: 0,
                sortition_params_changes_count: 0,
                rounds_count_dynamic_lambda: 0,
                dynamic_lambda: 0,
                executed_pbft_block: false,
                manager_period: 0,
                pillar_processed_period: 0,
                pillar_request_period: 0,
                anchor_dag_cache_count: 0,
                final_chain_dispatched: false,
                final_chain_blocks_per_year: 0,
                final_chain_last_block: 0,
            },
        );
        let session = self
            .finalization_runtime_session
            .as_mut()
            .expect("finalization session checked above");
        *session = report_pbft_finalization_runtime_action(
            session.clone(),
            PbftFinalizationRuntimeActionResult {
                action: validation.action,
                success: validation.accepted,
                status: validation.status.as_u8(),
                error_code: validation.error_code,
            },
        );
        Ok(next_pbft_finalization_runtime_action(session))
    }
}
