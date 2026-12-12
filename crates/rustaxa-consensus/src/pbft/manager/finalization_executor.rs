//! Owns the finalization cursor and checks executor reports.

use super::*;

impl PbftManagerGuard<'_> {
    fn clear_finalization_executor_runtime(&mut self) {
        self.finalization_runtime_session = None;
        self.finalization_runtime_plan = None;
        self.finalization_reward_votes_reset_generation = 0;
        self.finalization_sortition_commit_request = None;
    }

    /// Authenticates a retained sortition preview against the committed primary batch.
    ///
    /// Only a preview that emitted a concrete parameter change is recoverable:
    /// its exact RLP row supplies durable proof that primary storage committed.
    /// No-change previews intentionally return `None` because replaying them
    /// could advance hidden efficiency-window state without a durable cursor.
    fn authenticated_resume_sortition_request(
        &self,
        plan: &crate::pbft::finalization::PbftFinalizationPlan,
    ) -> Result<
        Option<crate::dag_transaction_service::DagTransactionSortitionFinalizationCommitRequest>,
    > {
        let Some(request) = self.finalization_sortition_commit_request else {
            return Ok(None);
        };
        if !plan.cleanup.update_sortition_params
            || !plan.storage_write_intent.update_sortition_params
            || request.finalized_period.period != plan.storage_write_intent.block_period
            || request.finalized_period.efficiency_counts.has_pivot
                != !plan.storage_write_intent.null_anchor
        {
            return Ok(None);
        }
        let Some(change) = request.expected_change else {
            return Ok(None);
        };
        let durable = self
            .storage
            .get_raw(Column::SortitionParamsChange, &change.period.to_le_bytes())?;
        Ok((durable.as_deref() == Some(change.to_rlp_bytes().as_slice())).then_some(request))
    }

    /// Applies terminal/error cleanup to one complete executor operation.
    ///
    /// Active external boundaries retain their plan and cursor. Complete,
    /// rejected, mismatched, failed, or operational-error outcomes clear every
    /// retained session, sortition preparation, and reset-generation proof.
    pub(crate) fn finish_finalization_executor(
        &mut self,
        result: Result<PbftFinalizationOwnedActionDrain>,
    ) -> Result<PbftFinalizationOwnedActionDrain> {
        match result {
            Ok(drain) => {
                if drain.next_step.complete
                    || drain.next_step.runtime_status
                        != crate::pbft::finalization::PbftFinalizationRuntimeStatus::Active
                {
                    self.clear_finalization_executor_runtime();
                }
                Ok(drain)
            }
            Err(error) => {
                self.clear_finalization_executor_runtime();
                Err(error)
            }
        }
    }

    /// Starts a fresh commit or recovers from stored rows. A fresh commit applies the
    /// primary batch before the manager processes subsequent actions. Recovery skips the
    /// primary batch and replays a sortition change only if the saved preview matches its
    /// stored row. Reward cursor recovery also requires the stored reset generation to
    /// match.
    pub(crate) fn start_finalization_executor<V: PbftRewardVoteResetStagePort>(
        &mut self,
        dag_transaction_service: &crate::dag_transaction_service::DagTransactionService,
        verified_votes: &V,
        request: PbftFinalizationExecutorStartRequest,
    ) -> Result<PbftFinalizationOwnedActionDrain> {
        let resume_mode = matches!(
            request.mode,
            PbftFinalizationExecutorStartMode::Resume { .. }
        );
        let resume_generation = if resume_mode
            && self.finalization_reward_votes_reset_generation != 0
            && self.finalization_reward_votes_reset_generation
                == self.storage.extra_reward_votes_reset_generation()
        {
            self.finalization_reward_votes_reset_generation
        } else {
            0
        };
        let resume_sortition_request = if resume_mode {
            self.authenticated_resume_sortition_request(&request.plan)
        } else {
            Ok(None)
        };
        self.clear_finalization_executor_runtime();
        let resume_sortition_request = resume_sortition_request?;
        if resume_mode {
            self.finalization_reward_votes_reset_generation = resume_generation;
            self.finalization_sortition_commit_request = resume_sortition_request;
        }

        let result = self.start_finalization_executor_inner(
            dag_transaction_service,
            verified_votes,
            request,
        );
        self.finish_finalization_executor(result)
    }

    /// Continues manager actions after a successful report. The caller must still invoke
    /// [`Self::finish_finalization_executor`] to clean up terminal state.
    pub(crate) fn continue_finalization_executor_from_step(
        &mut self,
        step: crate::pbft::finalization::PbftFinalizationRuntimeStep,
    ) -> Result<PbftFinalizationOwnedActionDrain> {
        if step.runtime_status == crate::pbft::finalization::PbftFinalizationRuntimeStatus::Active
            && step.has_action
        {
            self.drain_finalization_owned_actions()
        } else {
            Ok(owned_finalization_drain_outcome(false, false, step, ""))
        }
    }

    fn current_finalization_executor_step(
        &self,
    ) -> crate::pbft::finalization::PbftFinalizationRuntimeStep {
        use crate::pbft::finalization::{
            PbftFinalizationRuntimeStatus, PbftFinalizationRuntimeStep,
            next_pbft_finalization_runtime_action,
        };

        self.finalization_runtime_session
            .as_ref()
            .map(next_pbft_finalization_runtime_action)
            .unwrap_or_else(|| PbftFinalizationRuntimeStep {
                runtime_status: PbftFinalizationRuntimeStatus::ActionMismatch,
                has_action: false,
                action: None,
                action_index: 0,
                complete: false,
                error_code: "PBFT_FINALIZE_RUNTIME_SESSION_NOT_STARTED".to_string(),
            })
    }

    fn reject_finalization_cursor(
        &mut self,
        error_code: &str,
    ) -> crate::pbft::finalization::PbftFinalizationRuntimeStep {
        use crate::pbft::finalization::{
            PbftFinalizationRuntimeStatus, next_pbft_finalization_runtime_action,
        };

        let session = self
            .finalization_runtime_session
            .as_mut()
            .expect("active finalization step requires a session");
        session.runtime_status = PbftFinalizationRuntimeStatus::ActionMismatch;
        session.error_code = error_code.to_string();
        next_pbft_finalization_runtime_action(session)
    }

    fn report_finalization_live_mutation(
        &mut self,
        report: crate::pbft::finalization::PbftFinalizationLiveMutationReport,
    ) -> Result<crate::pbft::finalization::PbftFinalizationRuntimeStep> {
        use crate::pbft::finalization::{
            PbftFinalizationRuntimeActionResult, next_pbft_finalization_runtime_action,
            report_pbft_finalization_runtime_action,
            validate_pbft_finalization_live_mutation_report,
        };

        let plan = self
            .finalization_runtime_plan
            .as_ref()
            .ok_or_else(|| anyhow!("PBFT_FINALIZE_RUNTIME_PLAN_NOT_STARTED"))?;
        let validation = validate_pbft_finalization_live_mutation_report(plan, report);
        let session = self
            .finalization_runtime_session
            .as_mut()
            .expect("active finalization step requires a session");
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

    /// Calls the report builder only when the cursor identifies the pending action of an
    /// active session.
    pub(crate) fn advance_finalization_live_mutation(
        &mut self,
        cursor: u32,
        build_report: impl FnOnce(
            crate::pbft::finalization::PbftFinalizationRuntimeAction,
            &crate::pbft::finalization::PbftFinalizationStorageWriteIntent,
        )
            -> crate::pbft::finalization::PbftFinalizationLiveMutationReport,
    ) -> Result<crate::pbft::finalization::PbftFinalizationRuntimeStep> {
        use crate::pbft::finalization::PbftFinalizationRuntimeStatus;

        let current_step = self.current_finalization_executor_step();
        if current_step.runtime_status != PbftFinalizationRuntimeStatus::Active
            || !current_step.has_action
        {
            return Ok(current_step);
        }
        if cursor != current_step.action_index {
            return Ok(self.reject_finalization_cursor("PBFT_FINALIZE_RUNTIME_CURSOR_MISMATCH"));
        }
        let action = current_step
            .action
            .expect("active finalization step carries an action");
        let plan = self
            .finalization_runtime_plan
            .as_ref()
            .ok_or_else(|| anyhow!("PBFT_FINALIZE_RUNTIME_PLAN_NOT_STARTED"))?;
        let report = build_report(action, &plan.storage_write_intent);
        self.report_finalization_live_mutation(report)
    }

    /// Checks the cursor before reporting a failed action. The caller cleans up the
    /// terminal session.
    pub(crate) fn fail_finalization_external_effect(
        &mut self,
        cursor: u32,
        status: u8,
        error_code: String,
    ) -> Result<crate::pbft::finalization::PbftFinalizationRuntimeStep> {
        use crate::pbft::finalization::{
            PbftFinalizationRuntimeActionResult, PbftFinalizationRuntimeStatus,
            next_pbft_finalization_runtime_action, report_pbft_finalization_runtime_action,
        };

        let current_step = self.current_finalization_executor_step();
        if current_step.runtime_status != PbftFinalizationRuntimeStatus::Active
            || !current_step.has_action
        {
            return Ok(current_step);
        }
        if cursor != current_step.action_index {
            return Ok(self.reject_finalization_cursor("PBFT_FINALIZE_RUNTIME_CURSOR_MISMATCH"));
        }
        let action = current_step
            .action
            .expect("active finalization step carries an action");
        let session = self
            .finalization_runtime_session
            .as_mut()
            .expect("active finalization step requires a session");
        *session = report_pbft_finalization_runtime_action(
            session.clone(),
            PbftFinalizationRuntimeActionResult {
                action,
                success: false,
                status,
                error_code,
            },
        );
        Ok(next_pbft_finalization_runtime_action(session))
    }
}
