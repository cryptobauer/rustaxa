//! Prepares and acknowledges exact pillar blocks for PBFT finalization.

use super::*;

/// Requested pillar hash for the prepare half of PBFT finalization.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PillarBlockFinalizationRequest {
    pub requested_pillar_block_hash: [u8; 32],
}

/// Generation-bound finalization preparation and selected canonical votes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PillarBlockFinalizationPrepareResult {
    pub status: u8,
    pub success: bool,
    pub should_request_votes: bool,
    pub has_request_votes_period: bool,
    pub request_votes_period: u64,
    pub should_emit: bool,
    pub current_period: u64,
    pub current_hash: [u8; 32],
    pub block_weight: u64,
    pub selected_weight: u64,
    pub selected_vote_count: u64,
    pub prepared_pillar_block_period: u64,
    pub prepared_pillar_block_rlp: Vec<u8>,
    pub has_prepared_pillar_block: bool,
    pub preparation_anchor_generation: u64,
    pub preparation_token: u64,
    pub votes: Vec<PillarVoteRecord>,
}

/// Generation and one-time token for durable finalization acknowledgement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PillarBlockFinalizationAcknowledgeRequest {
    pub anchor_generation: u64,
    pub preparation_token: u64,
}

/// Canonical latest-finalized identity published after durable verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PillarBlockFinalizationAcknowledgeResult {
    pub should_emit: bool,
    pub latest_finalized_period: u64,
    pub latest_finalized_hash: [u8; 32],
}

impl PillarChainState {
    /// Prepares one pillar block for PBFT finalization.
    ///
    /// Inputs:
    /// - `request` carries only the requested hash. Current identity, canonical
    ///   block RLP, and latest-finalized identity come from the runtime
    ///   snapshot.
    ///
    /// Outputs:
    /// - Returns the deterministic pillar-finalization status plus selected
    ///   vote payloads when the ready path succeeds.
    /// - Returns a generation-bound one-time preparation token and the canonical
    ///   pillar block payload for the PBFT primary storage stage.
    ///
    /// Edge behavior:
    /// - `AlreadyFinalized` is checked before any live-vote lookup, so a
    ///   cleaned vote state cannot force duplicate finalization into
    ///   `MissingVotes`.
    /// - No storage is mutated in this call.
    /// - C++ still owns network requests, legacy `PillarVote` materialization,
    ///   event emission, and PBFT `PeriodData` payload assembly.
    pub(super) fn pbft_service_pillar_prepare_finalized_block_for_pbft(
        &mut self,
        request: PillarBlockFinalizationRequest,
    ) -> Result<PillarBlockFinalizationPrepareResult> {
        let requested_hash = H256::from(request.requested_pillar_block_hash);
        let snapshot = self
            .current_anchor
            .read()
            .map_err(|_| anyhow!("current pillar anchor lock poisoned"))?;
        let current_anchor = snapshot.anchor;
        let snapshot_generation = snapshot.generation;
        let current_block_rlp = snapshot.current_block_rlp.clone();
        let current_period = current_anchor
            .map(|anchor| anchor.period)
            .unwrap_or_default();
        let current_hash = current_anchor.map(|anchor| anchor.hash).unwrap_or_default();
        let lookup = if snapshot
            .latest_finalized_block
            .as_ref()
            .is_some_and(|block| block.hash() == requested_hash)
        {
            crate::pillar::votes::PillarVotesLookup {
                threshold_met: false,
                block_weight: 0,
                selected_weight: 0,
                votes: Vec::new(),
            }
        } else if current_anchor.is_some() && current_hash == requested_hash {
            if let Some(vote_period) = current_period.checked_add(1) {
                self.votes
                    .get_verified_votes(vote_period, requested_hash, true)
            } else {
                crate::pillar::votes::PillarVotesLookup {
                    threshold_met: false,
                    block_weight: 0,
                    selected_weight: 0,
                    votes: Vec::new(),
                }
            }
        } else {
            crate::pillar::votes::PillarVotesLookup {
                threshold_met: false,
                block_weight: 0,
                selected_weight: 0,
                votes: Vec::new(),
            }
        };

        let selected_vote_count = lookup.votes.len() as u64;
        let plan = plan_pillar_block_finalization(PillarBlockFinalizationFact {
            requested_pillar_block_hash: requested_hash,
            has_current_pillar_block: current_anchor.is_some(),
            current_period,
            current_hash,
            threshold_met: lookup.threshold_met,
            block_weight: lookup.block_weight,
            selected_weight: lookup.selected_weight,
            selected_vote_count,
            has_last_finalized_pillar_block: snapshot.latest_finalized_block.is_some(),
            last_finalized_hash: snapshot
                .latest_finalized_block
                .as_ref()
                .map(PillarBlock::hash)
                .unwrap_or_default(),
        });

        let votes = if plan.return_votes {
            lookup
                .votes
                .into_iter()
                .map(PillarVoteRecord::from)
                .collect()
        } else {
            Vec::new()
        };
        let success = plan.return_votes && !votes.is_empty();
        drop(snapshot);

        if plan.status == PillarBlockFinalizationStatus::Ready && plan.should_persist {
            let preparation_anchor_generation = snapshot_generation;
            let preparation_token =
                self.retain_finalization_preparation(PillarBlockFinalizationPreparation {
                    anchor_generation: preparation_anchor_generation,
                    prepared_pillar_block_period: plan.current_period,
                    prepared_pillar_block_rlp: current_block_rlp.clone(),
                    matching_vote_cleanup_min_period: plan
                        .current_period
                        .checked_add(1)
                        .unwrap_or(0),
                    should_emit: plan.should_emit,
                })?;

            return Ok(PillarBlockFinalizationPrepareResult {
                status: plan.status.as_u8(),
                success,
                should_request_votes: plan.should_request_votes,
                has_request_votes_period: plan.request_votes_period.is_some(),
                request_votes_period: plan.request_votes_period.unwrap_or_default(),
                should_emit: plan.should_emit,
                current_period: plan.current_period,
                current_hash: current_hash.0,
                block_weight: plan.block_weight,
                selected_weight: plan.selected_weight,
                selected_vote_count: plan.selected_vote_count,
                prepared_pillar_block_period: plan.current_period,
                prepared_pillar_block_rlp: current_block_rlp,
                has_prepared_pillar_block: true,
                preparation_anchor_generation,
                preparation_token,
                votes,
            });
        }

        Ok(PillarBlockFinalizationPrepareResult {
            status: plan.status.as_u8(),
            success,
            should_request_votes: plan.should_request_votes,
            has_request_votes_period: plan.request_votes_period.is_some(),
            request_votes_period: plan.request_votes_period.unwrap_or_default(),
            should_emit: plan.should_emit,
            current_period: plan.current_period,
            current_hash: current_hash.into(),
            block_weight: plan.block_weight,
            selected_weight: plan.selected_weight,
            selected_vote_count: plan.selected_vote_count,
            prepared_pillar_block_period: 0,
            prepared_pillar_block_rlp: Vec::new(),
            has_prepared_pillar_block: false,
            preparation_anchor_generation: snapshot_generation,
            preparation_token: 0,
            votes,
        })
    }

    /// Acknowledges one prepared pillar-block finalization.
    ///
    /// Inputs:
    /// - `request` binds a one-time preparation token to the generation observed
    ///   during prepare.
    /// - Snapshot generation and token must match to be eligible for acknowledgement.
    ///
    /// Outputs:
    /// - Mirrors the latest finalized pillar identity into the runtime snapshot.
    /// - Cleans matching in-memory vote state.
    /// - Returns whether compatibility event emission should run.
    pub(super) fn pbft_service_pillar_ack_finalize_block_for_pbft(
        &mut self,
        request: PillarBlockFinalizationAcknowledgeRequest,
    ) -> Result<PillarBlockFinalizationAcknowledgeResult> {
        let (
            preparation_anchor_generation,
            prepared_pillar_block_period,
            prepared_pillar_block_rlp,
            matching_vote_cleanup_min_period,
            should_emit,
        ) = {
            let snapshot = self
                .current_anchor
                .read()
                .map_err(|_| anyhow!("current pillar anchor lock poisoned"))?;
            ensure!(
                snapshot.generation == request.anchor_generation,
                "PILLAR_BLOCK_FINALIZATION_ACK_STALE_GENERATION"
            );

            let preparations = self
                .pillar_block_finalization_preparations
                .lock()
                .map_err(|_| anyhow!("pillar block finalization preparation lock poisoned"))?;
            let prepared = preparations
                .get(&request.preparation_token)
                .ok_or_else(|| anyhow!("PILLAR_BLOCK_FINALIZATION_ACK_TOKEN_REUSED"))?;
            ensure!(
                prepared.anchor_generation == request.anchor_generation,
                "PILLAR_BLOCK_FINALIZATION_ACK_MISMATCHED_GENERATION"
            );
            (
                prepared.anchor_generation,
                prepared.prepared_pillar_block_period,
                prepared.prepared_pillar_block_rlp.clone(),
                prepared.matching_vote_cleanup_min_period,
                prepared.should_emit,
            )
        };

        let persisted_block = self
            .storage
            .pillar()
            .rlp(prepared_pillar_block_period)?
            .ok_or_else(|| anyhow!("PILLAR_BLOCK_FINALIZATION_PREPARED_BLOCK_NOT_PERSISTENT"))?;
        ensure!(
            persisted_block == prepared_pillar_block_rlp,
            "PILLAR_BLOCK_FINALIZATION_PREPARED_BLOCK_MISMATCH"
        );

        let finalized_block = PillarBlock::decode_rlp(&prepared_pillar_block_rlp)?;
        let finalized_hash = finalized_block.hash();
        ensure!(
            finalized_block.encode_rlp() == prepared_pillar_block_rlp,
            "PILLAR_BLOCK_FINALIZATION_PREPARED_BLOCK_NON_CANONICAL"
        );

        {
            let mut snapshot = self
                .current_anchor
                .write()
                .map_err(|_| anyhow!("current pillar anchor lock poisoned"))?;
            ensure!(
                snapshot.generation == request.anchor_generation,
                "PILLAR_BLOCK_FINALIZATION_ACK_STALE_GENERATION"
            );
            snapshot.latest_finalized_block = Some(finalized_block);
            snapshot.latest_finalized_block_rlp = prepared_pillar_block_rlp.clone();
        }

        {
            let mut preparations = self
                .pillar_block_finalization_preparations
                .lock()
                .map_err(|_| anyhow!("pillar block finalization preparation lock poisoned"))?;
            let prepared = preparations
                .remove(&request.preparation_token)
                .ok_or_else(|| anyhow!("PILLAR_BLOCK_FINALIZATION_ACK_TOKEN_REUSED"))?;
            ensure!(
                prepared.anchor_generation == preparation_anchor_generation,
                "PILLAR_BLOCK_FINALIZATION_ACK_MISMATCHED_GENERATION"
            );
        }

        self.votes.erase_votes(matching_vote_cleanup_min_period);

        Ok(PillarBlockFinalizationAcknowledgeResult {
            should_emit,
            latest_finalized_period: prepared_pillar_block_period,
            latest_finalized_hash: finalized_hash.0,
        })
    }
}

impl PillarChainService {
    pub fn pbft_service_pillar_prepare_finalized_block_for_pbft(
        &self,
        request: PillarBlockFinalizationRequest,
    ) -> Result<PillarBlockFinalizationPrepareResult> {
        self.lock(true)?
            .pbft_service_pillar_prepare_finalized_block_for_pbft(request)
    }

    pub fn pbft_service_pillar_ack_finalize_block_for_pbft(
        &self,
        request: PillarBlockFinalizationAcknowledgeRequest,
    ) -> Result<PillarBlockFinalizationAcknowledgeResult> {
        self.lock(true)?
            .pbft_service_pillar_ack_finalize_block_for_pbft(request)
    }
}
