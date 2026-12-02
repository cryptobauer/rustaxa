//! Reads stored or live verified vote payloads without exposing the vote index.

use super::*;

fn load_stored_period_pillar_votes(
    storage: &Storage,
    period: u64,
    requested_hash: H256,
) -> Result<Vec<(PillarVote, H256)>> {
    let period_data = storage.period().data_raw(period)?;
    if period_data.is_empty() {
        return Ok(Vec::new());
    }

    let rlp = Rlp::new(&period_data);
    if rlp.item_count()? <= 4 {
        return Ok(Vec::new());
    }

    let votes_bundle_rlp = rlp.at(4)?.as_raw().to_vec();
    let votes = decode_optimized_pillar_votes_bundle_rlp(&votes_bundle_rlp)?;
    if votes.is_empty() {
        return Ok(Vec::new());
    }

    ensure!(
        votes
            .iter()
            .all(|vote| vote.period == period && vote.block_hash == requested_hash),
        "stored pillar vote bundle does not match requested period/hash"
    );

    Ok(votes
        .into_iter()
        .map(|vote| {
            let vote_hash = vote.hash(true);
            (vote, vote_hash)
        })
        .collect())
}

fn stored_votes_to_payload_lookup(
    stored_votes: Vec<(PillarVote, H256)>,
) -> PillarVotesPayloadLookup {
    PillarVotesPayloadLookup {
        threshold_met: !stored_votes.is_empty(),
        block_weight: 0,
        selected_weight: 0,
        votes: stored_votes
            .into_iter()
            .map(|(vote, vote_hash)| PillarVoteRecord {
                vote_hash: vote_hash.into(),
                weight: 0,
                vote_rlp: vote.encode_rlp(),
            })
            .collect(),
    }
}

impl From<crate::VerifiedPillarVote> for PillarVoteRecord {
    fn from(value: crate::VerifiedPillarVote) -> Self {
        Self {
            vote_hash: value.vote_hash.into(),
            weight: value.weight,
            vote_rlp: value.vote.encode_rlp(),
        }
    }
}

impl From<crate::pillar::votes::PillarVotesLookup> for PillarVotesPayloadLookup {
    fn from(value: crate::pillar::votes::PillarVotesLookup) -> Self {
        Self {
            threshold_met: value.threshold_met,
            block_weight: value.block_weight,
            selected_weight: value.selected_weight,
            votes: value
                .votes
                .into_iter()
                .map(PillarVoteRecord::from)
                .collect(),
        }
    }
}

impl From<ConsensusPillarVoteRelevancePlan> for PillarVoteRelevancePlan {
    fn from(value: ConsensusPillarVoteRelevancePlan) -> Self {
        Self {
            status: value.status_code(),
            is_relevant: value.is_relevant,
        }
    }
}

impl PillarChainState {
    /// Looks up pillar-vote payloads through the runtime-owned index.
    ///
    /// Inputs:
    /// - `period` and `block_hash` identify the requested pillar-vote set.
    /// - `above_threshold` preserves the live runtime selection contract for
    ///   callers that only want already-thresholded votes.
    ///
    /// Outputs:
    /// - Returns live runtime vote payloads when retained.
    /// - Falls back to the stored `PeriodData` pillar-vote bundle after restart
    ///   when the live runtime has no retained votes for the request.
    ///
    /// Invariants and edge behavior:
    /// - Storage fallback verifies the embedded period and block hash before
    ///   returning payloads so C++ does not decode unrelated period sidecars.
    /// - Stored period data does not preserve the original vote weights at this
    ///   boundary; fallback records therefore carry zero weight while preserving
    ///   canonical vote bytes and hashes for temporary C++ materialization.
    pub(super) fn pbft_service_pillar_get_verified_vote_payloads(
        &self,
        period: u64,
        block_hash: &[u8; 32],
        above_threshold: bool,
    ) -> Result<PillarVotesPayloadLookup> {
        let requested_hash = H256::from(*block_hash);
        let runtime_lookup = self
            .votes
            .get_verified_votes(period, requested_hash, above_threshold);
        if !runtime_lookup.votes.is_empty()
            || runtime_lookup.threshold_met
            || runtime_lookup.block_weight > 0
            || runtime_lookup.selected_weight > 0
        {
            return Ok(runtime_lookup.into());
        }

        let stored_votes =
            load_stored_period_pillar_votes(self.storage.as_ref(), period, requested_hash)?;
        Ok(stored_votes_to_payload_lookup(stored_votes))
    }
}

impl PillarChainService {
    pub fn pbft_service_pillar_get_verified_vote_payloads(
        &self,
        period: u64,
        block_hash: &[u8; 32],
        above_threshold: bool,
    ) -> Result<PillarVotesPayloadLookup> {
        self.lock(true)?
            .pbft_service_pillar_get_verified_vote_payloads(period, block_hash, above_threshold)
    }
}
