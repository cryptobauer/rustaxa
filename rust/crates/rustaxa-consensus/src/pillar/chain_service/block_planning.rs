//! Plans pillar block creation and linkage from exact anchor and vote-count facts.

use super::*;

/// Candidate fields for linkage validation against native finalized state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PillarBlockLinkageRequest {
    pub pillar_block_period: u64,
    pub pillar_block_previous_hash: H256,
    pub first_pillar_block_period: u64,
    pub pillar_blocks_interval: u64,
}

/// External block fields used with a native validator vote-count snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PillarBlockCreationRequest {
    pub pillar_block_period: u64,
    pub state_root: H256,
    pub bridge_root: H256,
    pub bridge_epoch: H256,
    pub first_pillar_block_period: u64,
    pub pillar_blocks_interval: u64,
}

/// Native block-creation output plus the snapshot facts retained by C++.
///
/// `anchor_generation` authenticates a later current-data apply. Current vote
/// counts preserve FinalChain order, while changes follow the deterministic
/// pillar planner's ordering and checked signed-range behavior.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PillarBlockCreationWithVoteCountsPlan {
    pub creation: PillarBlockCreationPlan,
    pub vote_count_changes: Vec<PillarValidatorVoteCountChange>,
    pub current_vote_counts: Vec<PillarValidatorVoteCount>,
    pub anchor_generation: u64,
}

fn plan_block_creation_from_state(
    state: &PillarChainState,
    request: PillarBlockCreationRequest,
    current_vote_counts: Vec<PillarValidatorVoteCount>,
    expected_anchor_generation: Option<u64>,
) -> Result<PillarBlockCreationWithVoteCountsPlan> {
    let snapshot = state
        .current_anchor
        .read()
        .map_err(|_| anyhow!("current pillar anchor lock poisoned"))?;
    if let Some(expected) = expected_anchor_generation {
        ensure!(
            snapshot.generation == expected,
            "PILLAR_BLOCK_CREATION_STALE_ANCHOR"
        );
    }
    let (last_finalized_period, last_finalized_hash) = snapshot
        .latest_finalized_block
        .as_ref()
        .map(|block| (Some(block.period), Some(block.hash())))
        .unwrap_or((None, None));
    let creation = plan_pillar_block_creation(PillarBlockCreationFact {
        pillar_block_period: request.pillar_block_period,
        state_root: request.state_root,
        bridge_root: request.bridge_root,
        bridge_epoch: request.bridge_epoch,
        first_pillar_block_period: request.first_pillar_block_period,
        pillar_blocks_interval: request.pillar_blocks_interval,
        last_finalized_period,
        last_finalized_hash,
    })?;
    let previous_vote_counts = if request.pillar_block_period == request.first_pillar_block_period {
        Vec::new()
    } else {
        ensure!(
            !snapshot.current_data_rlp.is_empty(),
            "current pillar vote-count snapshot is missing"
        );
        CurrentPillarBlockDataDb::decode_rlp(&snapshot.current_data_rlp)?
            .vote_counts
            .into_iter()
            .map(|value| PillarValidatorVoteCount {
                address: value.address,
                vote_count: value.vote_count,
            })
            .collect()
    };
    let vote_count_changes =
        plan_pillar_vote_count_changes(&current_vote_counts, &previous_vote_counts)?;
    Ok(PillarBlockCreationWithVoteCountsPlan {
        creation,
        vote_count_changes,
        current_vote_counts,
        anchor_generation: snapshot.generation,
    })
}

impl PillarChainService {
    /// Computes the strict-majority threshold for a supplied total vote count.
    ///
    /// Live readiness is required even though the arithmetic is pure, matching
    /// the previous bridge task contract. Every `u64` input is representable.
    pub fn consensus_threshold(&self, total_vote_count: u64) -> Result<u64> {
        drop(self.lock(true)?);
        Ok(plan_pillar_consensus_threshold(total_vote_count))
    }

    /// Plans block creation from native request and validator-count DTOs.
    ///
    /// This ready-required variant holds the outer state lock throughout the
    /// operation and returns the sampled generation for later durable apply.
    pub fn plan_block_creation(
        &self,
        request: PillarBlockCreationRequest,
        current_vote_counts: Vec<PillarValidatorVoteCount>,
    ) -> Result<PillarBlockCreationWithVoteCountsPlan> {
        let state = self.lock(true)?;
        plan_block_creation_from_state(&state, request, current_vote_counts, None)
    }

    /// Plans block creation only if an earlier external query's generation is current.
    ///
    /// The ready state is re-locked after the caller's external query. A
    /// generation mismatch returns `PILLAR_BLOCK_CREATION_STALE_ANCHOR` before
    /// any plan is returned or state is published.
    pub fn plan_block_creation_for_generation(
        &self,
        request: PillarBlockCreationRequest,
        current_vote_counts: Vec<PillarValidatorVoteCount>,
        expected_anchor_generation: u64,
    ) -> Result<PillarBlockCreationWithVoteCountsPlan> {
        let state = self.lock(true)?;
        plan_block_creation_from_state(
            &state,
            request,
            current_vote_counts,
            Some(expected_anchor_generation),
        )
    }

    /// Validates candidate parent linkage against native finalized state.
    ///
    /// Live readiness is required. Missing finalized state, interval overflow,
    /// period mismatch, and hash mismatch are represented by the native plan's
    /// stable status rather than bridge-shaped fields.
    pub fn plan_block_linkage(
        &self,
        request: PillarBlockLinkageRequest,
    ) -> Result<PillarBlockLinkagePlan> {
        let state = self.lock(true)?;
        let snapshot = state
            .current_anchor
            .read()
            .map_err(|_| anyhow!("current pillar anchor lock poisoned"))?;
        let (last_finalized_period, last_finalized_hash) = snapshot
            .latest_finalized_block
            .as_ref()
            .map(|block| (Some(block.period), Some(block.hash())))
            .unwrap_or((None, None));
        plan_pillar_block_linkage(PillarBlockLinkageFact {
            pillar_block_period: request.pillar_block_period,
            pillar_block_previous_hash: request.pillar_block_previous_hash,
            first_pillar_block_period: request.first_pillar_block_period,
            pillar_blocks_interval: request.pillar_blocks_interval,
            last_finalized_period,
            last_finalized_hash,
        })
    }
}
