//! Starts fresh or resumed finalization within the manager lock.

use super::*;

impl PbftManagerGuard<'_> {
    pub(super) fn start_finalization_executor_inner<V: PbftRewardVoteResetStagePort>(
        &mut self,
        dag_transaction_service: &crate::dag_transaction_service::DagTransactionService,
        verified_votes: &V,
        request: PbftFinalizationExecutorStartRequest,
    ) -> Result<PbftFinalizationOwnedActionDrain> {
        use crate::pbft::finalization::{
            inspect_pbft_finalization_resume, start_pbft_finalization_resume_runtime,
        };

        match request.mode {
            PbftFinalizationExecutorStartMode::Resume {
                final_chain_last_block,
            } => {
                let resume = inspect_pbft_finalization_resume(
                    self.storage.as_ref(),
                    &request.plan.storage_write_intent,
                    final_chain_last_block,
                )?;
                let replay_reward_cursor = request.plan.cleanup.reset_reward_votes
                    && request.plan.storage_write_intent.reset_reward_votes
                    && self.finalization_reward_votes_reset_generation != 0;
                let replay_sortition = self.finalization_sortition_commit_request.is_some();
                self.finalization_runtime_plan = Some(request.plan);
                let mut session = start_pbft_finalization_resume_runtime(&resume);
                if replay_reward_cursor
                    && matches!(
                        session.runtime_status,
                        crate::pbft::finalization::PbftFinalizationRuntimeStatus::Active
                            | crate::pbft::finalization::PbftFinalizationRuntimeStatus::Complete
                    )
                    && !session.actions.contains(
                        &crate::pbft::finalization::PbftFinalizationRuntimeAction::CommitRewardVotesResetRuntime,
                    )
                {
                    session.runtime_status =
                        crate::pbft::finalization::PbftFinalizationRuntimeStatus::Active;
                    session.actions.insert(
                        0,
                        crate::pbft::finalization::PbftFinalizationRuntimeAction::CommitRewardVotesResetRuntime,
                    );
                    session.next_action_index = 0;
                    session.last_action = None;
                }
                if replay_sortition
                    && matches!(
                        session.runtime_status,
                        crate::pbft::finalization::PbftFinalizationRuntimeStatus::Active
                            | crate::pbft::finalization::PbftFinalizationRuntimeStatus::Complete
                    )
                    && !session.actions.contains(
                        &crate::pbft::finalization::PbftFinalizationRuntimeAction::CommitSortitionRuntime,
                    )
                {
                    session.runtime_status =
                        crate::pbft::finalization::PbftFinalizationRuntimeStatus::Active;
                    session.actions.insert(
                        0,
                        crate::pbft::finalization::PbftFinalizationRuntimeAction::CommitSortitionRuntime,
                    );
                    session.next_action_index = 0;
                    session.last_action = None;
                }
                self.finalization_runtime_session = Some(session);
                self.drain_finalization_owned_actions()
            }
            PbftFinalizationExecutorStartMode::Fresh {
                primary_stages,
                sync,
            } => self.start_fresh_finalization_executor(
                dag_transaction_service,
                verified_votes,
                request.plan,
                primary_stages,
                sync,
            ),
            PbftFinalizationExecutorStartMode::Unknown => {
                Err(anyhow!("PBFT_FINALIZE_EXECUTOR_UNKNOWN_MODE"))
            }
        }
    }

    fn start_fresh_finalization_executor<V: PbftRewardVoteResetStagePort>(
        &mut self,
        dag_transaction_service: &crate::dag_transaction_service::DagTransactionService,
        verified_votes: &V,
        plan: crate::pbft::finalization::PbftFinalizationPlan,
        mut primary_stages: Vec<crate::pbft::finalization::PbftFinalizationStorageWriteStage>,
        sync: bool,
    ) -> Result<PbftFinalizationOwnedActionDrain> {
        use crate::pbft::finalization::{
            PbftFinalizationRuntimeAction, PbftFinalizationRuntimeActionResult,
            PbftFinalizationRuntimeStatus, apply_pbft_finalization_storage_writes,
            next_pbft_finalization_runtime_action, plan_pbft_finalization_runtime,
            report_pbft_finalization_runtime_action, start_pbft_finalization_runtime,
        };

        let runtime_plan = plan_pbft_finalization_runtime(&plan);
        self.finalization_runtime_session = Some(start_pbft_finalization_runtime(&runtime_plan));
        self.finalization_runtime_plan = Some(plan);
        let current_step = next_pbft_finalization_runtime_action(
            self.finalization_runtime_session
                .as_ref()
                .expect("fresh finalization session installed"),
        );
        if current_step.runtime_status != PbftFinalizationRuntimeStatus::Active
            || current_step.action != Some(PbftFinalizationRuntimeAction::ApplyPrimaryStorage)
        {
            return Ok(owned_finalization_drain_outcome(
                false,
                false,
                current_step,
                "PBFT_FINALIZE_PRIMARY_STORAGE_ACTION_MISSING",
            ));
        }

        let write_set = self
            .finalization_runtime_plan
            .as_ref()
            .expect("fresh finalization plan installed")
            .storage_write_intent
            .clone();
        reject_caller_owned_reward_vote_stages(&primary_stages)?;
        let reward_votes_guard = if write_set.reset_reward_votes {
            Some(verified_votes.lock_reward_votes()?)
        } else {
            None
        };
        if let Some(reward_votes_guard) = reward_votes_guard.as_ref() {
            prepare_pbft_finalization_reward_votes(
                reward_votes_guard,
                &write_set,
                &mut primary_stages,
            )?;
        }
        prepare_pbft_finalization_sortition(
            self,
            dag_transaction_service,
            &write_set,
            &mut primary_stages,
        )?;
        let apply_result = apply_pbft_finalization_storage_writes(
            self.storage.as_ref(),
            &write_set,
            primary_stages,
            sync,
        )?;
        drop(reward_votes_guard);
        let accepted = apply_result.status.is_success();
        self.finalization_reward_votes_reset_generation =
            apply_result.reward_votes_reset_generation;
        let session = self
            .finalization_runtime_session
            .take()
            .expect("fresh finalization session installed");
        self.finalization_runtime_session = Some(report_pbft_finalization_runtime_action(
            session,
            PbftFinalizationRuntimeActionResult {
                action: PbftFinalizationRuntimeAction::ApplyPrimaryStorage,
                success: accepted,
                status: apply_result.status.as_u8(),
                error_code: apply_result.error_code,
            },
        ));
        if !accepted {
            let next_step = next_pbft_finalization_runtime_action(
                self.finalization_runtime_session
                    .as_ref()
                    .expect("fresh finalization session retained"),
            );
            return Ok(owned_finalization_drain_outcome(
                false,
                false,
                next_step,
                "PBFT_FINALIZE_PRIMARY_STORAGE_REJECTED",
            ));
        }

        self.drain_finalization_owned_actions()
    }
}
