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

    /// Validates one external pillar vote with Rust-owned FinalChain composition.
    ///
    /// `vote_rlp` and `context` enter the checked network-admission path. The
    /// returned preparation plan preserves deterministic rejection status and
    /// recovered identity for the C++ facade. A ready preparation queries DPoS
    /// at `period - 1` without the pillar mutex; future and zero-weight results
    /// discard only that exact generation-bound preparation. Infrastructure
    /// errors also clean the exact preparation and propagate to the caller.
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

    /// Prepares, weights, and applies one pillar vote without exposing DPoS facts to C++.
    ///
    /// Checked external votes use `context`; trusted local/restart votes use the
    /// explicitly selected preparation route. Rust queries validator weight and,
    /// when required, total weight at `period - 1` after releasing the pillar
    /// mutex. Apply then reacquires the mutex and consumes the exact retained
    /// preparation, so anchor replacement returns the established stale status.
    /// The result includes compatibility identity and insertion telemetry; query
    /// failures never mutate aggregation state and clean only the matching token.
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

    /// Resolves the compatibility threshold directly from Rust FinalChain state.
    ///
    /// The caller supplies the DPoS period. Rust first verifies pillar readiness,
    /// releases its mutex, and queries the borrowed FinalChain. Ready totals are
    /// converted with the canonical strict-majority formula; future or failed
    /// snapshots return `available == false` plus the legacy-compatible error
    /// text rather than throwing. No pillar state is mutated.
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

    pub fn pbft_service_pillar_prepare_single_vote_admission(
        &self,
        vote_rlp: Vec<u8>,
        context: PillarVoteSingleAdmissionContext,
    ) -> Result<PillarVoteSingleAdmissionPreparePlan> {
        self.lock(true)?
            .pbft_service_pillar_prepare_single_vote_admission(vote_rlp, context)
    }

    pub fn pbft_service_pillar_prepare_trusted_single_vote_admission(
        &self,
        vote_rlp: Vec<u8>,
    ) -> Result<PillarVoteSingleAdmissionPreparePlan> {
        self.lock(false)?
            .pbft_service_pillar_prepare_trusted_single_vote_admission(vote_rlp)
    }

    pub fn pbft_service_pillar_plan_vote_relevance(
        &self,
        vote_rlp: Vec<u8>,
        context: PillarVoteRuntimeRelevanceContext,
    ) -> Result<PillarVoteRelevancePlan> {
        self.lock(true)?
            .pbft_service_pillar_plan_vote_relevance(vote_rlp, context)
    }

    pub fn pbft_service_pillar_apply_prepared_single_vote_admission(
        &self,
        input: PillarVoteSingleAdmissionApplyInput,
    ) -> Result<PillarVoteSingleAdmissionApplyPlan> {
        self.lock(false)?
            .pbft_service_pillar_apply_prepared_single_vote_admission(input)
    }

    pub fn pbft_service_pillar_prepare_weighted_rlp_bundle(
        &self,
        vote_rlps: Vec<PillarVoteRlpPayload>,
        required_votes_period: u64,
    ) -> Result<PillarVoteWeightedBundlePreparePlan> {
        self.lock(true)?
            .pbft_service_pillar_prepare_weighted_rlp_bundle(&vote_rlps, required_votes_period)
    }
}
