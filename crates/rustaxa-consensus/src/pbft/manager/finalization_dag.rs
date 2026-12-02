//! Commits finalization sortition and DAG order effects.

use super::*;

impl PbftManagerGuard<'_> {
    /// Commits the retained finalization sortition request and advances its runtime cursor.
    ///
    /// The lock-held task validates the current cursor and required
    /// `CommitSortitionRuntime` action, checks the retained native commit request
    /// against the accepted finalization plan, commits through the supplied
    /// DAG/transaction service, validates the resulting live facts, and reports
    /// the result to the manager-owned finalization runtime. Cursor and action
    /// failures return terminal runtime steps; missing or inconsistent retained
    /// state and sortition commit failures retain the stable
    /// `PBFT_FINALIZE_POST_STORAGE_SORTITION_INVARIANT` fatal prefix.
    ///
    /// The manager guard remains held while the DAG service acquires sortition,
    /// preserving manager-before-sortition lock order. A successful commit
    /// clears the retained request exactly once before runtime reporting.
    pub fn advance_finalization_sortition_commit(
        &mut self,
        dag_transaction_service: &crate::dag_transaction_service::DagTransactionService,
        cursor: u32,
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
        if current_step.action != Some(PbftFinalizationRuntimeAction::CommitSortitionRuntime) {
            let action = current_step
                .action
                .expect("active finalization step must carry an action");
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
        let commit_request = self.finalization_sortition_commit_request.ok_or_else(|| {
            anyhow!("PBFT_FINALIZE_POST_STORAGE_SORTITION_INVARIANT:MISSING_PREPARATION")
        })?;
        if commit_request.finalized_period.period != plan.storage_write_intent.block_period
            || commit_request.finalized_period.efficiency_counts.has_pivot
                != !plan.storage_write_intent.null_anchor
        {
            return Err(anyhow!(
                "PBFT_FINALIZE_POST_STORAGE_SORTITION_INVARIANT:PREPARATION_PLAN_MISMATCH"
            ));
        }
        let committed = dag_transaction_service
            .commit_finalized_period_with_live_snapshot(commit_request)
            .map_err(|err| anyhow!("PBFT_FINALIZE_POST_STORAGE_SORTITION_INVARIANT:{err}"))?;
        self.finalization_sortition_commit_request = None;

        let mut report = PbftFinalizationLiveMutationReport {
            action: PbftFinalizationRuntimeAction::CommitSortitionRuntime,
            block_period: plan.storage_write_intent.block_period,
            pbft_block_hash: plan.storage_write_intent.pbft_block_hash,
            anchor_hash: plan.storage_write_intent.anchor_hash,
            dag_finalized_count: 0,
            finalized_transaction_count: 0,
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
            sortition_current_threshold_upper: committed.current_threshold_upper,
            sortition_params_changes_count: committed.params_changes_count,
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
        };
        if let Some(change) = committed.change {
            report.sortition_changed = true;
            report.sortition_change_period = change.period;
            report.sortition_change_interval_efficiency = change.interval_efficiency;
            report.sortition_change_threshold_upper = change.threshold_upper;
        }
        let validation = validate_pbft_finalization_live_mutation_report(&plan, report);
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

    /// Applies one finalized-DAG order update and advances finalization cursor.
    ///
    /// This validates the cursor and required `SetDagBlockOrder` action before
    /// resolving the accepted finalization write-set into ordered hashes and
    /// applying them through the DAG/transaction runtime. It then validates the
    /// derived finalized-count fact and advances the local finalization cursor.
    ///
    /// The returned tuple includes Rust-side compatibility effects and is
    /// populated only when the DAG mutation is attempted.
    pub fn advance_finalization_set_dag_order(
        &mut self,
        dag_transaction_service: &crate::dag_transaction_service::DagTransactionService,
        cursor: u32,
    ) -> Result<(
        crate::pbft::finalization::PbftFinalizationRuntimeStep,
        Vec<H256>,
        bool,
    )> {
        use crate::pbft::finalization::{
            PbftFinalizationLiveMutationReport, PbftFinalizationRuntimeAction,
            PbftFinalizationRuntimeActionResult, PbftFinalizationRuntimeStatus,
            PbftFinalizationRuntimeStep, next_pbft_finalization_runtime_action,
            report_pbft_finalization_runtime_action,
            validate_pbft_finalization_live_mutation_report,
        };

        let Some(session) = self.finalization_runtime_session.as_ref() else {
            return Ok((
                PbftFinalizationRuntimeStep {
                    runtime_status: PbftFinalizationRuntimeStatus::ActionMismatch,
                    has_action: false,
                    action: None,
                    action_index: 0,
                    complete: false,
                    error_code: "PBFT_FINALIZE_RUNTIME_SESSION_NOT_STARTED".to_string(),
                },
                Vec::new(),
                false,
            ));
        };

        let current_step = next_pbft_finalization_runtime_action(session);
        if current_step.runtime_status != PbftFinalizationRuntimeStatus::Active
            || !current_step.has_action
        {
            return Ok((current_step, Vec::new(), false));
        }

        if cursor != current_step.action_index {
            let session = self
                .finalization_runtime_session
                .as_mut()
                .expect("finalization session checked above");
            session.runtime_status = PbftFinalizationRuntimeStatus::ActionMismatch;
            session.error_code = "PBFT_FINALIZE_RUNTIME_CURSOR_MISMATCH".to_string();
            return Ok((
                next_pbft_finalization_runtime_action(session),
                Vec::new(),
                false,
            ));
        }

        let action = current_step
            .action
            .expect("active finalization step must carry an action");
        if action != PbftFinalizationRuntimeAction::SetDagBlockOrder {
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
            return Ok((
                next_pbft_finalization_runtime_action(session),
                Vec::new(),
                false,
            ));
        }

        let plan = self
            .finalization_runtime_plan
            .clone()
            .ok_or_else(|| anyhow!("PBFT_FINALIZE_RUNTIME_PLAN_NOT_STARTED"))?;
        let finalized_order = plan
            .storage_write_intent
            .dag_block_period_writes
            .iter()
            .map(|entry| entry.hash)
            .collect::<Vec<_>>();
        let finalized = dag_transaction_service.apply_finalized_order(
            plan.storage_write_intent.anchor_hash,
            plan.storage_write_intent.block_period,
            finalized_order,
        )?;
        let report = PbftFinalizationLiveMutationReport {
            action,
            block_period: plan.storage_write_intent.block_period,
            pbft_block_hash: plan.storage_write_intent.pbft_block_hash,
            anchor_hash: plan.storage_write_intent.anchor_hash,
            dag_finalized_count: u64::try_from(finalized.finalized_count)
                .context("PBFT_FINALIZE_DAG_FINALIZED_COUNT_OVERFLOW")?,
            finalized_transaction_count: 0,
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
        };
        let validation = validate_pbft_finalization_live_mutation_report(&plan, report);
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

        Ok((
            next_pbft_finalization_runtime_action(session),
            finalized.expired_hashes,
            true,
        ))
    }
}
