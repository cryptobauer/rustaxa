//! Resolves FinalChain facts before applying a pillar vote under the owner lock.

use super::*;

fn single_with_final_chain_rejection(
    prepared: &PillarVoteSingleAdmissionPreparePlan,
    status: u8,
) -> PillarVoteSingleAdmissionWithFinalChainPlan {
    PillarVoteSingleAdmissionWithFinalChainPlan {
        status,
        accepted: false,
        duplicate: false,
        conflict_found: false,
        conflicting_vote_hash: [0; 32],
        block_weight: 0,
        validator_vote_count: 0,
        period: prepared.period,
        vote_hash: prepared.vote_hash,
        voter: prepared.voter,
    }
}

fn single_validation_result(
    prepared: &PillarVoteSingleAdmissionPreparePlan,
) -> PillarVoteSingleAdmissionValidationPlan {
    PillarVoteSingleAdmissionValidationPlan {
        status: prepared.status,
        period: prepared.period,
        vote_hash: prepared.vote_hash,
        voter: prepared.voter,
    }
}

impl PillarChainService {
    /// Completes non-mutating pillar-vote validation with one exact external
    /// validator-weight fact.
    ///
    /// Positive weight preserves the retained preparation for the immediately
    /// following admission call, matching the legacy validate-then-admit flow.
    /// Zero weight consumes only the matching preparation and returns the
    /// deterministic not-eligible status.
    pub fn pbft_service_pillar_validate_prepared_single_vote_external_facts(
        &self,
        mut prepared: PillarVoteSingleAdmissionPreparePlan,
        validator_vote_count: u64,
    ) -> Result<PillarVoteSingleAdmissionValidationPlan> {
        if !prepared.can_query_dpos || prepared.period == 0 {
            return Ok(single_validation_result(&prepared));
        }
        if validator_vote_count > 0 {
            return Ok(single_validation_result(&prepared));
        }
        self.lock(true)?.discard_single_vote_preparation(
            H256::from(prepared.vote_hash),
            prepared.anchor_generation,
        )?;
        prepared.status = PILLAR_VOTE_STATUS_NOT_ELIGIBLE;
        prepared.can_query_dpos = false;
        Ok(single_validation_result(&prepared))
    }

    /// Reads eligible vote counts at `period - 1` outside the pillar lock. Future state,
    /// zero weight or a query error discards only the matching preparation.
    pub fn pbft_service_pillar_validate_single_vote_with_final_chain(
        &self,
        final_chain: &FinalChain,
        vote_rlp: Vec<u8>,
        context: PillarVoteSingleAdmissionContext,
    ) -> Result<PillarVoteSingleAdmissionValidationPlan> {
        let mut prepared = self
            .lock(true)?
            .pbft_service_pillar_prepare_single_vote_admission(vote_rlp, context)?;
        if !prepared.can_query_dpos || prepared.period == 0 {
            return Ok(single_validation_result(&prepared));
        }

        let vote_hash = H256::from(prepared.vote_hash);
        let vote_count =
            final_chain.pbft_dpos_eligible_vote_count(prepared.period - 1, prepared.voter);
        match vote_count {
            Ok(Some(weight)) if weight > 0 => Ok(single_validation_result(&prepared)),
            Ok(Some(_)) => {
                self.lock(true)?
                    .discard_single_vote_preparation(vote_hash, prepared.anchor_generation)?;
                prepared.status = PILLAR_VOTE_STATUS_NOT_ELIGIBLE;
                prepared.can_query_dpos = false;
                Ok(single_validation_result(&prepared))
            }
            Ok(None) => {
                self.lock(true)?
                    .discard_single_vote_preparation(vote_hash, prepared.anchor_generation)?;
                prepared.status = PILLAR_VOTE_STATUS_FUTURE_PERIOD;
                prepared.can_query_dpos = false;
                Ok(single_validation_result(&prepared))
            }
            Err(error) => {
                self.lock(true)?
                    .discard_single_vote_preparation(vote_hash, prepared.anchor_generation)?;
                Err(error)
            }
        }
    }

    /// Releases the pillar lock for validator and total vote count queries at `period - 1`.
    /// Application consumes the pending preparation and checks that the anchor generation
    /// is still current.
    pub fn pbft_service_pillar_apply_single_vote_with_final_chain(
        &self,
        final_chain: &FinalChain,
        vote_rlp: Vec<u8>,
        context: PillarVoteSingleAdmissionContext,
        trusted_local_or_restore: bool,
    ) -> Result<PillarVoteSingleAdmissionWithFinalChainPlan> {
        let prepared = if trusted_local_or_restore {
            self.lock(false)?
                .pbft_service_pillar_prepare_trusted_single_vote_admission(vote_rlp)?
        } else {
            self.lock(true)?
                .pbft_service_pillar_prepare_single_vote_admission(vote_rlp, context)?
        };
        if !prepared.can_query_dpos || prepared.period == 0 {
            return Ok(single_with_final_chain_rejection(
                &prepared,
                prepared.status,
            ));
        }

        let vote_hash = H256::from(prepared.vote_hash);
        let dpos_period = prepared.period - 1;
        let validator_vote_count =
            match final_chain.pbft_dpos_eligible_vote_count(dpos_period, prepared.voter) {
                Ok(Some(weight)) if weight > 0 => weight,
                Ok(Some(_)) => {
                    self.lock(false)?
                        .discard_single_vote_preparation(vote_hash, prepared.anchor_generation)?;
                    return Ok(single_with_final_chain_rejection(
                        &prepared,
                        PILLAR_VOTE_STATUS_NOT_ELIGIBLE,
                    ));
                }
                Ok(None) => {
                    self.lock(false)?
                        .discard_single_vote_preparation(vote_hash, prepared.anchor_generation)?;
                    return Ok(single_with_final_chain_rejection(
                        &prepared,
                        PILLAR_VOTE_STATUS_FUTURE_PERIOD,
                    ));
                }
                Err(error) => {
                    self.lock(false)?
                        .discard_single_vote_preparation(vote_hash, prepared.anchor_generation)?;
                    return Err(error);
                }
            };
        let total_eligible_vote_count = if prepared.needs_threshold {
            match final_chain.pbft_dpos_eligible_total_vote_count(dpos_period) {
                Ok(Some(total)) => Some(total),
                Ok(None) => {
                    self.lock(false)?
                        .discard_single_vote_preparation(vote_hash, prepared.anchor_generation)?;
                    return Ok(single_with_final_chain_rejection(
                        &prepared,
                        PILLAR_VOTE_STATUS_FUTURE_PERIOD,
                    ));
                }
                Err(error) => {
                    self.lock(false)?
                        .discard_single_vote_preparation(vote_hash, prepared.anchor_generation)?;
                    return Err(error);
                }
            }
        } else {
            None
        };
        let applied = self
            .lock(false)?
            .pbft_service_pillar_apply_prepared_single_vote_admission(
                PillarVoteSingleAdmissionApplyInput {
                    vote_hash: prepared.vote_hash,
                    validator_vote_count,
                    has_total_eligible_vote_count: total_eligible_vote_count.is_some(),
                    total_eligible_vote_count: total_eligible_vote_count.unwrap_or_default(),
                },
            )?;
        Ok(PillarVoteSingleAdmissionWithFinalChainPlan {
            status: applied.status,
            accepted: applied.accepted,
            duplicate: applied.duplicate,
            conflict_found: applied.conflict_found,
            conflicting_vote_hash: applied.conflicting_vote_hash,
            block_weight: applied.block_weight,
            validator_vote_count,
            period: prepared.period,
            vote_hash: prepared.vote_hash,
            voter: prepared.voter,
        })
    }

    /// Computes a strict majority from the total eligible vote count at the supplied DPoS
    /// period. A future or failed lookup yields `available == false`.
    pub fn pbft_service_pillar_consensus_threshold_with_final_chain(
        &self,
        final_chain: &FinalChain,
        period: u64,
    ) -> Result<PillarConsensusThresholdLookup> {
        drop(self.lock(true)?);
        Ok(
            match final_chain.pbft_dpos_eligible_total_vote_count(period) {
                Ok(Some(total)) => PillarConsensusThresholdLookup {
                    available: true,
                    threshold: crate::pillar::chain::plan_pillar_consensus_threshold(total),
                    error_code: String::new(),
                },
                Ok(None) => PillarConsensusThresholdLookup {
                    available: false,
                    threshold: 0,
                    error_code: "PBFT_FINAL_CHAIN_TOTAL_VOTES_FUTURE_PERIOD".into(),
                },
                Err(error) => PillarConsensusThresholdLookup {
                    available: false,
                    threshold: 0,
                    error_code: format!("PBFT_FINAL_CHAIN_TOTAL_VOTES_UNAVAILABLE: {error}"),
                },
            },
        )
    }

    /// Checks a peer vote against the current anchor and vote index before the validator
    /// weight lookup.
    pub fn pbft_service_pillar_prepare_single_vote_admission(
        &self,
        vote_rlp: Vec<u8>,
        context: PillarVoteSingleAdmissionContext,
    ) -> Result<PillarVoteSingleAdmissionPreparePlan> {
        self.lock(true)?
            .pbft_service_pillar_prepare_single_vote_admission(vote_rlp, context)
    }

    /// Use only for local or restored votes. This path permits preparation during startup
    /// and skips network relevance checks.
    pub fn pbft_service_pillar_prepare_trusted_single_vote_admission(
        &self,
        vote_rlp: Vec<u8>,
    ) -> Result<PillarVoteSingleAdmissionPreparePlan> {
        self.lock(false)?
            .pbft_service_pillar_prepare_trusted_single_vote_admission(vote_rlp)
    }

    /// Checks whether a vote can be useful under the current schedule without reserving an
    /// admission.
    pub fn pbft_service_pillar_plan_vote_relevance(
        &self,
        vote_rlp: Vec<u8>,
        context: PillarVoteRuntimeRelevanceContext,
    ) -> Result<PillarVoteRelevancePlan> {
        self.lock(true)?
            .pbft_service_pillar_plan_vote_relevance(vote_rlp, context)
    }

    /// Pass the validator weight for the prepared vote. A change of anchor can invalidate
    /// the preparation.
    pub fn pbft_service_pillar_apply_prepared_single_vote_admission(
        &self,
        input: PillarVoteSingleAdmissionApplyInput,
    ) -> Result<PillarVoteSingleAdmissionApplyPlan> {
        self.lock(false)?
            .pbft_service_pillar_apply_prepared_single_vote_admission(input)
    }

    /// Retain the returned anchor generation while resolving the weights for this bundle.
    pub fn pbft_service_pillar_prepare_weighted_rlp_bundle(
        &self,
        vote_rlps: Vec<PillarVoteRlpPayload>,
        required_votes_period: u64,
    ) -> Result<PillarVoteWeightedBundlePreparePlan> {
        self.lock(true)?
            .pbft_service_pillar_prepare_weighted_rlp_bundle(&vote_rlps, required_votes_period)
    }
}
