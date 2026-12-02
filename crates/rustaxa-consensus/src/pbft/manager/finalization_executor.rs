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

    /// Starts or resumes finalization and advances to the first external action.
    ///
    /// The task clears any stale executor, preserves only a storage-proven
    /// reward-reset generation for resume, derives the native cursor, prepares
    /// sortition under manager-before-sortition lock order, atomically applies
    /// fresh primary storage, reports that action, and drains consecutive
    /// manager-owned actions. Resume derives its durable tail from native
    /// storage and never reapplies primary writes. It prepends a concrete
    /// sortition change only when the retained preview matches its exact durable
    /// row, then prepends reward-cursor publication only when both the accepted
    /// plan and current storage reset generation authenticate that recovery
    /// action. No-change sortition previews remain non-replayable.
    ///
    /// The returned drain contains the first DAG, transaction, vote, FinalChain,
    /// pillar, period-advance, or network action for the C++ leaf executor.
    /// Rejected/complete sessions and all errors clear retained executor state;
    /// active external boundaries retain the plan and cursor. Unknown mode,
    /// storage failures, malformed preparation, and invalid retained invariants
    /// fail closed without publishing sortition state.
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

    /// Drains native manager actions after one subsystem or leaf action.
    ///
    /// Active steps enter the owned drain; terminal steps are projected without
    /// further mutation. Cleanup remains the caller's responsibility through
    /// [`Self::finish_finalization_executor`].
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

    /// Validates one typed external-leaf success against the retained plan.
    ///
    /// The echoed cursor must identify the current native action. The supplied
    /// builder receives that typed action and immutable storage intent, returns
    /// the narrow observed facts, and is never invoked for stale cursors or
    /// terminal sessions. Validation reports through the native runtime cursor.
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

    /// Records failure of the current external finalization leaf.
    ///
    /// Cursor mismatch fails closed without accepting the external status.
    /// Otherwise the current typed action is reported failed with the supplied
    /// stable status and error. The returned terminal step is cleaned up by the
    /// enclosing application-service operation.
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
