//! Checks vote validation and thresholds against native FinalChain state.

use super::*;
use crate::network::service::measure_pbft_vote_stage;
use rustaxa_pbft_voting::validation::StrictVrfVerification;

impl PbftService {
    /// Validates one canonical PBFT vote through Rust-owned FinalChain composition.
    ///
    /// The validation flow preserves bridge-compatible status precedence:
    /// voter DPoS read first, VRF key lookup second, and total DPoS read last.
    /// Replay-cache marking is applied only to the terminal validation decision and
    /// never while FinalChain lookups are in flight.
    ///
    /// `canonical_vote_rlp` is the signed vote payload and `request` contains
    /// immutable validation policy. The result contains the canonical validation,
    /// replay-publication outcome, and an optional weighted payload ready for the
    /// compatibility boundary. FinalChain lookup failures become terminal
    /// `UnknownError` validations; decode, payload construction, and vote-lock
    /// failures return an error.
    pub fn validate_verified_vote_with_final_chain(
        &self,
        final_chain: &FinalChain,
        canonical_vote_rlp: &[u8],
        request: PbftVoteAdmissionValidationRequest,
    ) -> Result<(
        PbftCanonicalVoteValidation,
        PbftVoteRuntimeReplayOutcome,
        Option<Vec<u8>>,
    )> {
        let validation = self.validate_vote_bytes(final_chain, canonical_vote_rlp, request)?;
        let replay = self
            .verified_votes()
            .lock()?
            .record_validation_replay(&validation);
        let weighted_vote_rlp = (validation.accepted && validation.weight_calculated)
            .then(|| {
                build_weighted_pbft_vote_payload(canonical_vote_rlp, validation.calculated_weight)
                    .map(|payload| payload.vote_rlp)
            })
            .transpose()?;
        Ok((validation, replay, weighted_vote_rlp))
    }

    /// Strictly validates every previous-block certificate vote embedded in a
    /// startup replay period before external FinalChain execution.
    ///
    /// Canonical bundle decoding and FinalChain DPoS/VRF facts stay native.
    /// Accepted votes publish the same bounded replay marker as live strict
    /// validation; any malformed or rejected vote aborts startup before the
    /// non-idempotent EVM leaf is called.
    pub(crate) fn validate_startup_replay_cert_votes(
        &self,
        final_chain: &FinalChain,
        period: u64,
        period_data_rlp: &[u8],
    ) -> Result<Vec<Vec<u8>>> {
        let votes = crate::consensus_query_api::pbft_cert_votes_from_period_data_bytes(
            period,
            period_data_rlp,
        )?;
        let mut weighted_votes = Vec::with_capacity(votes.len());
        for vote in votes {
            let (validation, _, weighted_vote_rlp) = self.validate_verified_vote_with_final_chain(
                final_chain,
                &vote,
                PbftVoteAdmissionValidationRequest {
                    strict_vrf: true,
                    committee_size: self.committee_size,
                    number_of_proposers: self.number_of_proposers,
                    has_preverified_weight: false,
                    preverified_weight: 0,
                },
            )?;
            ensure!(
                validation.accepted,
                "CONSENSUS_STARTUP_CERT_VOTE_REJECTED:{period}:{}",
                validation.error_code
            );
            weighted_votes.push(
                weighted_vote_rlp.with_context(|| {
                    format!("CONSENSUS_STARTUP_CERT_VOTE_WEIGHT_MISSING:{period}")
                })?,
            );
        }
        Ok(weighted_votes)
    }

    /// Computes one PBFT `2t+1` threshold and resolves total eligible DPoS
    /// through Rust-owned FinalChain composition when required.
    ///
    /// `fact` supplies only period, vote type, and committee policy; caller-owned
    /// chain or DPoS values are overwritten. A cache hit returns without a
    /// FinalChain lookup. A miss samples total stake without either the chain or
    /// vote lock held, refreshes the chain head, and returns the typed planner
    /// result; missing future state and lookup errors remain fail-closed statuses.
    pub fn verified_votes_two_t_plus_one_threshold_with_final_chain(
        &self,
        final_chain: &FinalChain,
        mut fact: PbftTwoTPlusOneThresholdFact,
    ) -> Result<PbftTwoTPlusOneThresholdPlan> {
        fact.has_total_dpos_votes_count = false;
        fact.total_dpos_votes_count = 0;
        fact.future_dpos_state = false;
        fact.unknown_error = false;
        fact.current_pbft_chain_size = self
            .chain()
            .read()
            .map_err(|_| anyhow::anyhow!("PBFT_SERVICE_CHAIN_LOCK_POISONED"))?
            .state
            .head()
            .size;

        let initial = {
            let mut votes = self.verified_votes().lock()?;
            votes.plan_two_t_plus_one_threshold(fact)
        };
        if !initial.needs_total_dpos_votes {
            return Ok(initial);
        }

        match measure_pbft_vote_stage!(
            ReadThresholdStake,
            final_chain.pbft_dpos_eligible_total_vote_count(fact.pbft_period)
        ) {
            Ok(Some(total)) => {
                fact.has_total_dpos_votes_count = true;
                fact.total_dpos_votes_count = total;
            }
            Ok(None) => fact.future_dpos_state = true,
            Err(_) => fact.unknown_error = true,
        }

        fact.current_pbft_chain_size = self
            .chain()
            .read()
            .map_err(|_| anyhow::anyhow!("PBFT_SERVICE_CHAIN_LOCK_POISONED"))?
            .state
            .head()
            .size;

        let resolved = {
            let mut votes = self.verified_votes().lock()?;
            votes.plan_two_t_plus_one_threshold(fact)
        };
        Ok(resolved)
    }

    /// Resolves a public-client PBFT quorum without exposing configuration or mutable vote state.
    ///
    /// The application query facade supplies only the semantic period and vote
    /// kind. Committee policy, the live chain head, cached totals, and exact
    /// FinalChain DPoS state are composed here. The returned planner preserves
    /// typed future-state and infrastructure failure statuses.
    pub fn public_vote_threshold(
        &self,
        final_chain: &FinalChain,
        period: u64,
        vote_type: PbftVoteType,
    ) -> Result<PbftTwoTPlusOneThresholdPlan> {
        self.verified_votes_two_t_plus_one_threshold_with_final_chain(
            final_chain,
            PbftTwoTPlusOneThresholdFact {
                pbft_period: period,
                vote_type,
                current_pbft_chain_size: 0,
                committee_size: self.committee_size,
                number_of_proposers: self.number_of_proposers,
                has_total_dpos_votes_count: false,
                total_dpos_votes_count: 0,
                future_dpos_state: false,
                unknown_error: false,
            },
        )
    }

    /// Qualifies restored votes that can still affect local signing and round changes.
    pub(crate) fn check_restored_live_votes(&self, final_chain: &FinalChain) -> Result<()> {
        let current = self.manager_snapshot().period;
        let storage = Arc::clone(&self.manager.lock().storage);
        let facts = PbftVoteAdmissionValidationRequest {
            strict_vrf: true,
            committee_size: self.committee_size,
            number_of_proposers: self.number_of_proposers,
            has_preverified_weight: false,
            preverified_weight: 0,
        };
        let qualify = |payload: &[u8],
                       inspection: &crate::pbft_vote_validation::PbftCanonicalVoteInspection|
         -> Result<u64> {
            let checked = self.validate_vote_bytes(final_chain, payload, facts)?;
            ensure!(
                checked.accepted
                    && checked.weight_calculated
                    && inspection.has_embedded_weight
                    && checked.calculated_weight == inspection.embedded_weight,
                "PRODUCTION_RESTORED_LIVE_VOTE_REJECTED:{:#x}:{}",
                inspection.vote_hash,
                checked.error_code
            );
            Ok(checked.calculated_weight)
        };
        for record in storage.pbft().own_verified_vote_records()? {
            let inspection = inspect_canonical_pbft_vote(&record.vote_rlp)?;
            if inspection.period >= current {
                qualify(&record.vote_rlp, &inspection)?;
            }
        }
        for bundle in storage.pbft().two_t_plus_one_votes_bundles()? {
            let rlp = Rlp::new(&bundle.votes_bundle_rlp);
            let first = inspect_canonical_pbft_vote(rlp.at(0)?.as_raw())?;
            if first.period < current {
                continue;
            }
            let threshold =
                self.public_vote_threshold(final_chain, first.period - 1, first.vote_type)?;
            let mut weight = 0_u64;
            let mut voters = std::collections::HashSet::new();
            for item in rlp.iter() {
                let inspection = inspect_canonical_pbft_vote(item.as_raw())?;
                ensure!(
                    voters.insert(inspection.recovered_voter),
                    "PRODUCTION_RESTORED_LIVE_QUORUM_DUPLICATE_VOTER:{:#x}",
                    inspection.recovered_voter
                );
                weight = weight
                    .checked_add(qualify(item.as_raw(), &inspection)?)
                    .context("PRODUCTION_RESTORED_LIVE_QUORUM_WEIGHT_OVERFLOW")?;
            }
            ensure!(
                threshold.status == PbftTwoTPlusOneThresholdStatus::Available
                    && threshold.has_threshold
                    && threshold.threshold > 0
                    && weight >= threshold.threshold,
                "PRODUCTION_RESTORED_LIVE_QUORUM_REJECTED:{}:{}",
                first.period,
                first.round
            );
        }
        Ok(())
    }

    pub(super) fn validate_vote_bytes(
        &self,
        final_chain: &FinalChain,
        canonical_vote_rlp: &[u8],
        request: PbftVoteAdmissionValidationRequest,
    ) -> Result<PbftCanonicalVoteValidation> {
        self.validate_inspected_vote(
            final_chain,
            &mut InspectedPbftVote::from_rlp(canonical_vote_rlp)?,
            request,
        )
    }

    pub(super) fn validate_inspected_vote(
        &self,
        final_chain: &FinalChain,
        vote: &mut InspectedPbftVote,
        request: PbftVoteAdmissionValidationRequest,
    ) -> Result<PbftCanonicalVoteValidation> {
        self.validate_inspected_vote_with_cache(final_chain, vote, request, None)
    }

    pub(super) fn validate_inspected_vote_with_cache(
        &self,
        final_chain: &FinalChain,
        vote: &mut InspectedPbftVote,
        request: PbftVoteAdmissionValidationRequest,
        cache: Option<&StrictVrfVerificationCache>,
    ) -> Result<PbftCanonicalVoteValidation> {
        let inspection = vote.inspection();
        let mut facts = PbftVoteValidationExternalFacts {
            voter_dpos_ready: false,
            voter_dpos_vote_count: 0,
            total_dpos_ready: false,
            total_dpos_vote_count: 0,
            future_dpos_state: false,
            unknown_error: false,
            vrf_key_ready: false,
            has_vrf_key: false,
            vrf_public_key: [0; 32],
            strict_vrf: request.strict_vrf,
            committee_size: request.committee_size,
            number_of_proposers: request.number_of_proposers,
            has_preverified_weight: request.has_preverified_weight,
            preverified_weight: request.preverified_weight,
        };

        if inspection.status != PbftCanonicalVoteInspectionStatus::Valid
            || request.has_preverified_weight
        {
            return vote.validate(facts);
        }
        let Some(dpos_period) = inspection.period.checked_sub(1) else {
            facts.unknown_error = true;
            return vote.validate(facts);
        };

        let voter = inspection.recovered_voter.0;
        match measure_pbft_vote_stage!(
            ReadVoterStake,
            final_chain.pbft_dpos_eligible_vote_count(dpos_period, voter)
        ) {
            Ok(Some(votes)) => {
                facts.voter_dpos_ready = true;
                facts.voter_dpos_vote_count = votes;
            }
            Ok(None) => facts.future_dpos_state = true,
            Err(_) => facts.unknown_error = true,
        }
        let validation = vote.validate(facts)?;
        if validation.rejected {
            return Ok(validation);
        }

        let cached_key = if self.strict_ingress {
            None
        } else {
            self.verified_votes().lock()?.validation_vrf_key(voter)
        };
        if let Some(key) = cached_key {
            facts.has_vrf_key = true;
            facts.vrf_public_key = key;
        } else {
            match measure_pbft_vote_stage!(
                LoadVrfKey,
                final_chain.pbft_vrf_key_with_fallback(dpos_period, voter)
            ) {
                Ok(Some(key)) => {
                    facts.has_vrf_key = true;
                    facts.vrf_public_key = key;
                    if !self.strict_ingress {
                        self.verified_votes()
                            .lock()?
                            .cache_validation_vrf_key(voter, key);
                    }
                }
                Ok(None) => {}
                Err(_) => facts.unknown_error = true,
            }
        }

        facts.vrf_key_ready = !facts.unknown_error;

        let validation = measure_pbft_vote_stage!(
            CheckVrfProof,
            vote.validate_with_strict_vrf_cache(facts, cache, |verification| match verification {
                StrictVrfVerification::Invoked =>
                    measure_pbft_vote_stage!(StrictVrfInvocations, ()),
                StrictVrfVerification::CacheHit => measure_pbft_vote_stage!(StrictVrfCacheHits, ()),
            })
        )?;
        if validation.rejected {
            return Ok(validation);
        }

        match measure_pbft_vote_stage!(
            ReadTotalStake,
            final_chain.pbft_dpos_eligible_total_vote_count(dpos_period)
        ) {
            Ok(Some(total)) => {
                facts.total_dpos_ready = true;
                facts.total_dpos_vote_count = total;
            }
            Ok(None) => facts.future_dpos_state = true,
            Err(_) => facts.unknown_error = true,
        }

        measure_pbft_vote_stage!(
            CalculateWeight,
            vote.validate_with_strict_vrf_cache(facts, cache, |_| {})
        )
    }
}
