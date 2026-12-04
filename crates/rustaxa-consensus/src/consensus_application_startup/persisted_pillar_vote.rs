//! Restores the local vote for a pillar block awaiting finalization.

use super::*;

impl StartupPersistedPillarVote {
    /// Returns the DPoS period only if this vote can still contribute to finalization.
    pub(crate) fn pending_anchor_period(
        &self,
        current: &[u8],
        latest_finalized: &[u8],
    ) -> Result<Option<rustaxa_types::FinalChainBlockNumber>> {
        if current.is_empty() || current == latest_finalized {
            return Ok(None);
        }
        let anchor = PillarBlock::decode_rlp(current)?;
        let vote = PillarVote::decode_rlp(&self.vote_rlp)?;
        Ok(
            (vote.block_hash == anchor.hash() && self.dpos_period == anchor.period)
                .then_some(anchor.period.into()),
        )
    }
}

/// Re-admits one durable own-pillar vote using exact external DPoS facts.
///
/// The vote is already persisted, so this operation only restores native
/// aggregation state. Its canonical identity must match the retained startup
/// plan, and zero validator weight is rejected instead of silently publishing
/// bootstrap readiness without the vote.
pub fn apply_startup_persisted_pillar_vote(
    persisted: &StartupPersistedPillarVote,
    validator_vote_count: u64,
    total_eligible_vote_count: u64,
    pbft: &PbftService,
) -> Result<()> {
    let prepared = pbft.prepare_single_pillar_vote_external_facts(
        persisted.vote_rlp.clone(),
        PillarVoteSingleAdmissionContext {
            first_pillar_block_period: 0,
            pillar_blocks_interval: 0,
        },
        true,
    )?;
    ensure!(
        prepared.can_query_dpos,
        "CONSENSUS_STARTUP_PERSISTED_PILLAR_VOTE_PREPARATION_REJECTED"
    );
    ensure!(
        prepared.period == persisted.period && prepared.voter == persisted.voter,
        "CONSENSUS_STARTUP_PERSISTED_PILLAR_VOTE_IDENTITY_MISMATCH"
    );
    let applied = pbft.apply_prepared_single_pillar_vote_external_facts(
        PillarVoteSingleAdmissionApplyInput {
            vote_hash: prepared.vote_hash,
            validator_vote_count,
            has_total_eligible_vote_count: prepared.needs_threshold,
            total_eligible_vote_count: if prepared.needs_threshold {
                total_eligible_vote_count
            } else {
                0
            },
        },
    )?;
    ensure!(
        applied.accepted || applied.duplicate,
        "CONSENSUS_STARTUP_PERSISTED_PILLAR_VOTE_REJECTED:{}",
        applied.status
    );
    Ok(())
}
