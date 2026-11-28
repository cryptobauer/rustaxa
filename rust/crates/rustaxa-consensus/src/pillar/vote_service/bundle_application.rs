//! Resolves FinalChain facts and admits a canonical pillar vote bundle.

use super::*;

fn bundle_with_final_chain_rejection(
    prepare_status: u8,
    missing_threshold: bool,
    status: u8,
    first_bad_vote_hash: [u8; 32],
) -> PillarVoteBundleWithFinalChainPlan {
    PillarVoteBundleWithFinalChainPlan {
        prepare_status,
        missing_threshold,
        status,
        block_weight: 0,
        selected_weight: 0,
        first_bad_vote_hash,
        insert_failed: false,
        insert_failed_vote_hash: [0; 32],
        applied_votes: 0,
    }
}

impl PillarChainService {
    pub fn pbft_service_pillar_apply_weighted_rlp_bundle(
        &self,
        input: PillarVoteWeightedBundleApplyInput,
    ) -> Result<PillarVoteBundleApplyPlan> {
        self.lock(true)?
            .pbft_service_pillar_apply_weighted_rlp_bundle(input)
    }

    /// Inspects, weights, and applies one synced pillar-vote bundle in Rust.
    ///
    /// Canonical vote bytes are inspected and bound to the current anchor before
    /// the pillar mutex is released. Total and ordered validator weights are then
    /// queried at `required_votes_period - 1`; zero/unavailable validator weight
    /// preserves the first-bad-vote rejection, while an unavailable total marks
    /// `missing_threshold`. Apply reacquires the mutex and verifies the prepared
    /// anchor generation before initializing or mutating vote aggregation.
    pub fn pbft_service_pillar_apply_rlp_bundle_with_final_chain(
        &self,
        final_chain: &FinalChain,
        vote_rlps: Vec<PillarVoteRlpPayload>,
        required_votes_period: u64,
    ) -> Result<PillarVoteBundleWithFinalChainPlan> {
        let canonical_rlps = vote_rlps
            .iter()
            .map(|payload| payload.vote_rlp.clone())
            .collect::<Vec<_>>();
        let prepared = self
            .lock(true)?
            .pbft_service_pillar_prepare_weighted_rlp_bundle(vote_rlps, required_votes_period)?;
        if !prepared.can_query_dpos || required_votes_period == 0 {
            let status = match prepared.status {
                PILLAR_VOTE_BUNDLE_STATUS_EMPTY => PILLAR_VOTE_BUNDLE_STATUS_EMPTY,
                PILLAR_VOTE_BUNDLE_STATUS_PREVALIDATION_FAILED => {
                    PILLAR_VOTE_BUNDLE_STATUS_PREVALIDATION_FAILED
                }
                _ => PILLAR_VOTE_STATUS_UNKNOWN,
            };
            return Ok(bundle_with_final_chain_rejection(
                prepared.status,
                false,
                status,
                prepared.first_bad_vote_hash,
            ));
        }

        let dpos_period = required_votes_period - 1;
        let total_vote_count = match final_chain.pbft_dpos_eligible_total_vote_count(dpos_period) {
            Ok(Some(total)) => total,
            Ok(None) | Err(_) => {
                return Ok(bundle_with_final_chain_rejection(
                    prepared.status,
                    true,
                    PILLAR_VOTE_STATUS_UNKNOWN,
                    prepared.first_bad_vote_hash,
                ));
            }
        };
        ensure!(
            prepared.inspections.len() == canonical_rlps.len(),
            "pillar bundle inspection count mismatch"
        );
        let mut weighted = Vec::with_capacity(canonical_rlps.len());
        for (inspection, vote_rlp) in prepared.inspections.iter().zip(canonical_rlps) {
            let weight = final_chain
                .pbft_dpos_eligible_vote_count(dpos_period, inspection.voter)
                .ok()
                .flatten()
                .unwrap_or_default();
            if weight == 0 {
                return Ok(bundle_with_final_chain_rejection(
                    prepared.status,
                    false,
                    PILLAR_VOTE_BUNDLE_STATUS_ZERO_WEIGHT,
                    inspection.vote_hash,
                ));
            }
            weighted.push(PillarVoteWeightedRlpPayload { vote_rlp, weight });
        }
        let applied = self
            .lock(true)?
            .pbft_service_pillar_apply_weighted_rlp_bundle(PillarVoteWeightedBundleApplyInput {
                votes: weighted,
                required_votes_period,
                threshold: crate::pillar::chain::plan_pillar_consensus_threshold(total_vote_count),
                anchor_generation: prepared.anchor_generation,
            })?;
        Ok(PillarVoteBundleWithFinalChainPlan {
            prepare_status: prepared.status,
            missing_threshold: false,
            status: applied.status,
            block_weight: applied.block_weight,
            selected_weight: applied.selected_weight,
            first_bad_vote_hash: applied.first_bad_vote_hash,
            insert_failed: applied.insert_failed,
            insert_failed_vote_hash: applied.insert_failed_vote_hash,
            applied_votes: applied.applied_votes,
        })
    }
}
