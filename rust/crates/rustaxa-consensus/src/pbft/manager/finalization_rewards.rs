//! Persists finalization reward votes and validates reset provenance.

use super::*;

impl PbftManagerGuard<'_> {
    /// Commits the retained reward-vote cursor and advances its finalization cursor.
    ///
    /// The task owns cursor/action classification, derives the exact certified
    /// vote identity from the accepted finalization plan, publishes that cursor
    /// through the native verified-vote owner, verifies the nonzero reset
    /// generation against both this session and shared storage, then builds and
    /// validates the complete live-mutation report. Rejected cursor publication
    /// is a fatal post-storage invariant; no C++ vote-manager report participates
    /// in the operation.
    pub fn advance_finalization_reward_votes_reset<V: PbftRewardVoteCursorCommitPort>(
        &mut self,
        verified_votes: &V,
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

        let action = current_step
            .action
            .expect("active finalization step must carry an action");
        if action != PbftFinalizationRuntimeAction::CommitRewardVotesResetRuntime {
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
        let reset_generation = self.finalization_reward_votes_reset_generation;
        let committed = verified_votes
            .commit_reward_vote_cursor(crate::pbft_vote_runtime::RewardVoteCursorCommitRequest {
                cursor: crate::pbft_vote_runtime::RewardVoteCursor {
                    period: plan.storage_write_intent.reward_vote_period,
                    round: plan.storage_write_intent.reward_vote_round,
                    step: plan.storage_write_intent.reward_vote_step,
                    block_hash: plan.storage_write_intent.reward_vote_block_hash,
                },
                reset_generation,
            })
            .map_err(|error| {
                anyhow!("PBFT_FINALIZE_POST_STORAGE_REWARD_VOTES_INVARIANT:{error}")
            })?;
        if committed.status == crate::pbft_vote_runtime::RewardVoteCursorCommitStatus::Rejected {
            return Err(anyhow!(
                "PBFT_FINALIZE_POST_STORAGE_REWARD_VOTES_INVARIANT:{}",
                committed.error_code
            ));
        }
        let reset_provenance_valid = committed.reset_generation != 0
            && committed.reset_generation == reset_generation
            && committed.reset_generation == self.storage.extra_reward_votes_reset_generation();
        let live_report = PbftFinalizationLiveMutationReport {
            action,
            block_period: plan.storage_write_intent.block_period,
            pbft_block_hash: plan.storage_write_intent.pbft_block_hash,
            anchor_hash: plan.storage_write_intent.anchor_hash,
            dag_finalized_count: 0,
            finalized_transaction_count: 0,
            pbft_chain_size: 0,
            pbft_chain_head_hash: H256::zero(),
            pbft_chain_last_anchor_hash: H256::zero(),
            reward_votes_period: committed.cursor.period,
            reward_votes_round: committed.cursor.round,
            reward_votes_block_hash: committed.cursor.block_hash,
            reward_votes_reset_provenance_valid: reset_provenance_valid,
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
        let validation = validate_pbft_finalization_live_mutation_report(&plan, live_report);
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
