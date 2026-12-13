//! Appends and publishes the owner finalization batch and successor.

use super::*;

impl PbftService {
    /// Appends the existing finalization and period-reset plans without writes.
    pub(crate) fn append_owner_finalization(
        &self,
        dag: &DagTransactionService,
        request: crate::pbft::application_finalization::PbftApplicationFinalizationRequest,
        checked: &crate::pbft_execution_validation::PbftExecutionRequest,
        batch: &mut StorageWriteBatch,
        renew: bool,
        pillar_anchor: Option<crate::pbft::application_finalization::OwnerPillarAnchor>,
    ) -> Result<OwnerFinalizationBatch> {
        use crate::pbft::finalization::PbftFinalizationStorageWriteStage;
        use crate::pbft::manager::{PbftRewardVoteResetStageGuard, PbftRewardVoteResetStagePort};
        let (plan, pillar_reference) =
            crate::pbft::application_finalization::plan_owner_finalization(self, request, checked)?;
        let manager = self.manager.lock();
        let write = &plan.storage_write_intent;
        let mut primary_stage = PbftFinalizationStorageWriteStage::default();
        if let Some(pillar) = &pillar_reference {
            primary_stage.has_prepared_pillar_block = true;
            primary_stage.prepared_pillar_block_period = pillar.prepared_pillar_block_period;
            primary_stage.prepared_pillar_block_rlp = pillar.prepared_pillar_block_rlp.clone();
        }
        if let Some(anchor) = &pillar_anchor {
            manager
                .storage
                .stage_current_pillar_data(batch, &anchor.data_rlp)?;
        }
        let mut stages = vec![primary_stage];
        let rewards = self.verified_votes.lock_reward_votes()?;
        let mut reward = rewards.prepare_reward_votes_reset_stage(
            crate::pbft_vote_runtime::RewardVoteResetPrepareRequest {
                requested: true,
                cursor: crate::pbft_vote_runtime::RewardVoteCursor {
                    period: write.reward_vote_period,
                    round: write.reward_vote_round,
                    step: write.reward_vote_step,
                    block_hash: write.reward_vote_block_hash,
                },
            },
        )?;
        reward.extra_reward_vote_hashes = manager.storage.pbft().extra_reward_vote_hashes()?;
        let reward_cursor = rustaxa_storage::StoredFinalizedRewardVoteCursor {
            period: write.reward_vote_period,
            round: write.reward_vote_round,
            step: write.reward_vote_step,
            block_hash: write.reward_vote_block_hash,
            votes_bundle_rlp: reward.reward_votes_bundle_rlp.clone(),
        };
        stages.push(reward);
        let mut sortition = None;
        if write.update_sortition_params {
            let head = self.pbft_chain_head();
            let counts = crate::sortition::decode_period_efficiency_counts(&write.period_data_rlp)?;
            let finalized =
                crate::dag_transaction_service::DagTransactionSortitionFinalizationRequest {
                    period: write.block_period,
                    efficiency_counts: counts,
                    non_empty_pbft_chain_size: head
                        .non_empty_size
                        .checked_add(1)
                        .context("PRODUCTION_SORTITION_SIZE_OVERFLOW")?,
                };
            let (updated, change) = dag.prepare_owner_finalized_sortition(finalized)?;
            sortition = Some(updated);
            if let Some(change) = change {
                stages.push(PbftFinalizationStorageWriteStage {
                    stage: 3,
                    has_sortition_params_change: true,
                    sortition_params_change_period: change.period,
                    sortition_params_change_interval_efficiency: change.interval_efficiency,
                    sortition_params_change_threshold_upper: change.threshold_upper,
                    ..Default::default()
                });
            }
        }
        if write.apply_dynamic_lambda_update {
            stages.push(PbftFinalizationStorageWriteStage {
                stage: 1,
                rounds_count_dynamic_lambda: write.rounds_count_dynamic_lambda,
                dynamic_lambda: write.dynamic_lambda,
                ..Default::default()
            });
        }
        stages.push(PbftFinalizationStorageWriteStage {
            stage: 2,
            ..Default::default()
        });
        let applied = crate::pbft::finalization::apply_pbft_finalization_storage_writes_to_batch(
            &manager.storage,
            batch,
            write,
            stages,
        )?;
        ensure!(
            applied.status.is_success(),
            "PRODUCTION_PRIMARY_FINALIZATION_REJECTED:{}",
            applied.error_code
        );
        let next = write
            .block_period
            .checked_add(1)
            .context("PRODUCTION_PERIOD_OVERFLOW")?;
        let mut successor_manager = renew.then(|| manager.state.prepare_owner_period_successor());
        if let Some(successor) = successor_manager.as_mut()
            && write.apply_dynamic_lambda_update
        {
            let updated = successor.apply_committed_dynamic_lambda(
                write.rounds_count_dynamic_lambda,
                write.dynamic_lambda,
            );
            ensure!(
                updated.error_code.is_empty(),
                "PRODUCTION_PERIOD_LAMBDA_REJECTED"
            );
        }
        let reset = successor_manager
            .as_ref()
            .unwrap_or(&manager.state)
            .plan_lifecycle_transition(PbftManagerLifecycleTransitionRequest {
                kind: crate::pbft::manager::PbftManagerTransitionKind::ResetConsensus,
                target_period: next,
                target_round: 1,
                has_network_next_voting_step: false,
                network_next_voting_step: 0,
            });
        ensure!(
            reset.status == PbftManagerTransitionStatus::Ready,
            "PRODUCTION_PERIOD_RESET_REJECTED:{}",
            reset.error_code
        );
        crate::pbft::manager::append_transition_storage_to_batch(&manager.storage, batch, &reset)
            .map_err(|e| anyhow::anyhow!("PRODUCTION_PERIOD_RESET_STORAGE:{}", e.error_code))?;
        if reset.clear_own_votes {
            for hash in manager.storage.pbft().own_verified_vote_hashes()? {
                manager
                    .storage
                    .pbft()
                    .remove_own_verified_vote_in_batch(batch, hash)?;
            }
        }
        manager.storage.pbft().write_manager_status_in_batch(
            batch,
            crate::pbft::manager::PBFT_MGR_STATUS_EXECUTED_BLOCK,
            false,
        )?;
        let proposed = self
            .proposed_blocks
            .read()
            .map_err(|_| anyhow::anyhow!("PRODUCTION_PROPOSAL_LOCK_POISONED"))?;
        let removed = proposed.cleanup_candidates(next);
        crate::pbft::proposed_blocks::append_proposed_blocks_cleanup_to_batch(
            &manager.storage,
            batch,
            &removed,
        )?;
        let successor = if let Some(mut successor) = successor_manager {
            ensure!(
                manager.runtime_session.is_none()
                    && (write.anchor_hash.is_zero() == write.null_anchor)
                    && (!write.null_anchor
                        || (write.dag_block_period_writes.is_empty()
                            && write.transaction_location_writes.is_empty())),
                "PRODUCTION_PERIOD_SUCCESSOR_INPUTS"
            );
            let chain = manager
                .chain
                .read()
                .map_err(|_| anyhow::anyhow!("PBFT_CHAIN_SERVICE_LOCK_POISONED"))?;
            let prior = chain.state.head();
            let next_head = chain
                .state
                .project_update(write.pbft_block_hash, write.anchor_hash)?;
            let prior_manager = manager.state.snapshot();
            ensure!(
                next_head.size == write.block_period && prior_manager.period == write.block_period,
                "PRODUCTION_PERIOD_SUCCESSOR_PRIOR"
            );
            successor.apply_committed_transition(&reset);
            successor.record_committed_reset(next, &reset);
            successor.apply_committed_executed_block_reset();
            let advance = successor.plan_advance_period_after_reset(next_head.size);
            ensure!(
                advance.accepted && advance.new_period == next,
                "PRODUCTION_PERIOD_ADVANCE_REJECTED"
            );
            let advanced = successor.apply_committed_period_advance(next);
            ensure!(
                advanced.error_code.is_empty() && advanced.period == next,
                "PRODUCTION_PERIOD_ADVANCE_REJECTED"
            );
            Some(OwnerPbftSuccessor {
                prior,
                anchor: write.anchor_hash,
                next: next_head,
                head_payload: write.pbft_head_payload.clone(),
                prior_manager,
                manager: successor,
                reset,
                removed_proposals: removed,
            })
        } else {
            None
        };
        Ok(OwnerFinalizationBatch {
            reward: reward_cursor,
            successor,
            pillar_reference,
            pillar_anchor,
            sortition,
        })
    }

    pub(crate) fn install_owner_pillar_updates(
        &self,
        reference: Option<PillarBlockFinalizationPrepareResult>,
        anchor: Option<crate::pbft::application_finalization::OwnerPillarAnchor>,
    ) -> Result<()> {
        if let Some(prepared) = reference {
            self.acknowledge_pillar_block_finalization(
                PillarBlockFinalizationAcknowledgeRequest {
                    anchor_generation: prepared.preparation_anchor_generation,
                    preparation_token: prepared.preparation_token,
                },
            )?;
        }
        if let Some(anchor) = anchor {
            self.pillar()
                .install_committed_current_block_data(anchor.data_rlp, anchor.generation)?;
        }
        Ok(())
    }

    pub(crate) fn install_owner_successor(
        &self,
        successor: OwnerPbftSuccessor,
        scope: &rustaxa_storage::application_control::ApplicationReadScope<'_>,
    ) -> Result<()> {
        let mut manager = self.manager.lock();
        ensure!(
            scope.is_current()
                && manager.state.snapshot() == successor.prior_manager
                && manager
                    .storage
                    .pbft()
                    .head(successor.next.head_hash)?
                    .as_deref()
                    == Some(successor.head_payload.as_slice()),
            "PRODUCTION_PERIOD_SUCCESSOR_SOURCE_CHANGED"
        );
        crate::pbft::manager::check_owner_period_reset_storage(&manager.storage, &successor.reset)?;
        let service = manager.chain.clone();
        let mut chain = service
            .write()
            .map_err(|_| anyhow::anyhow!("PBFT_CHAIN_SERVICE_LOCK_POISONED"))?;
        ensure!(
            chain.state.head() == successor.prior
                && chain
                    .state
                    .project_update(successor.next.last_pbft_block_hash, successor.anchor)?
                    == successor.next,
            "PRODUCTION_PERIOD_SUCCESSOR_CHAIN_CHANGED"
        );
        let mut votes = self.verified_votes.lock()?;
        let mut proposed = self
            .proposed_blocks
            .write()
            .map_err(|_| anyhow::anyhow!("PRODUCTION_PROPOSAL_LOCK_POISONED"))?;
        ensure!(
            proposed.cleanup_candidates(successor.manager.snapshot().period)
                == successor.removed_proposals,
            "PRODUCTION_PERIOD_SUCCESSOR_PROPOSALS_CHANGED"
        );
        let cleanup = votes.plan_cleanup_votes_by_period(successor.next.size);
        chain.state = crate::pbft::chain::PbftChain::new(successor.next)?;
        votes.apply_cleanup_votes_by_period(&cleanup);
        for removed in successor.removed_proposals {
            proposed.remove_period(removed.period);
        }
        manager.state = successor.manager;
        Ok(())
    }
}
