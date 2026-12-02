//! Prepares, signs, and commits local PBFT vote tasks.

use super::*;

impl PbftService {
    /// Generates one canonical weighted PBFT vote after compositional FinalChain reads.
    ///
    /// The service validates the vote period conversion (`period - 1`) before any
    /// state lookup and preserves the legacy C++ error strings for unavailable
    /// FinalChain rows. This method returns `Result::Err` for malformed
    /// wallets, malformed proofs, and explicit FinalChain-query failures; zero
    /// stake/total cases remain returned as typed rejected payloads. Voter stake
    /// is always read before total stake, and zero voter stake skips the total
    /// lookup. No PBFT service lock is held while FinalChain is queried.
    pub fn generate_signed_vote_with_weight(
        &self,
        final_chain: &FinalChain,
        input: PbftVoteGenerationInput,
        committee_size: u64,
        number_of_proposers: u64,
    ) -> Result<PbftGeneratedVote> {
        self.require_unguarded_historical_vote(input.period, input.block_hash)?;
        let dpos_period = input
            .period
            .checked_sub(1)
            .ok_or_else(|| anyhow::anyhow!("PBFT_VOTE_GENERATION_PERIOD_UNDERFLOW"))?;
        let voter = input.expected_voter;

        let voter_dpos_vote_count =
            match final_chain.pbft_dpos_eligible_vote_count(dpos_period, voter.0) {
                Ok(Some(votes)) => votes,
                Ok(None) => anyhow::bail!("PBFT_FINAL_CHAIN_ADDRESS_FACT_FUTURE_PERIOD"),
                Err(err) => {
                    anyhow::bail!("PBFT_FINAL_CHAIN_ADDRESS_FACT_UNAVAILABLE: {err}")
                }
            };

        if voter_dpos_vote_count == 0 {
            return generate_pbft_vote_with_weight(
                input,
                PbftVoteWeightFacts {
                    voter_dpos_vote_count,
                    total_dpos_vote_count: 0,
                    committee_size,
                    number_of_proposers,
                },
            );
        }

        let total_dpos_vote_count =
            match final_chain.pbft_dpos_eligible_total_vote_count(dpos_period) {
                Ok(Some(total)) => total,
                Ok(None) => {
                    anyhow::bail!("PBFT_FINAL_CHAIN_TOTAL_VOTES_FACT_FUTURE_PERIOD")
                }
                Err(err) => {
                    anyhow::bail!("PBFT_FINAL_CHAIN_TOTAL_VOTES_FACT_UNAVAILABLE: {err}")
                }
            };

        generate_pbft_vote_with_weight(
            input,
            PbftVoteWeightFacts {
                voter_dpos_vote_count,
                total_dpos_vote_count,
                committee_size,
                number_of_proposers,
            },
        )
    }

    /// Prepares the signing stage for one application-root state vote.
    ///
    /// The request contains only public identity and a host-produced VRF proof.
    /// This operation derives the authoritative period-minus-one DPoS facts and
    /// restored committee policy internally. Zero stake or zero sortition weight
    /// returns `None`, while unavailable FinalChain state remains an error.
    pub fn prepare_state_vote_signing(
        &self,
        final_chain: &FinalChain,
        request: PbftVoteVrfRequest,
        vrf_proof: Vec<u8>,
    ) -> Result<Option<PbftVoteSigningRequest>> {
        self.require_unguarded_historical_vote(request.input().period, request.input().block_hash)?;
        self.prepare_state_vote_signing_inner(final_chain, request, vrf_proof)
    }

    /// Checks the exact candidate before it can reach the vote signing leaf.
    /// The returned admission retains its immutable snapshot for later stages.
    pub fn prepare_state_vote_signing_guarded(
        &self,
        final_chain: &FinalChain,
        request: PbftVoteVrfRequest,
        vrf_proof: Vec<u8>,
        block_rlp: &[u8],
    ) -> Result<
        std::result::Result<
            (
                crate::pbft::execution_guard::PbftExecutionAdmission,
                Option<PbftVoteSigningRequest>,
            ),
            crate::pbft::execution_guard::PbftExecutionRefusal,
        >,
    > {
        let guard = self
            .execution_guard
            .as_ref()
            .context("PBFT_EXECUTION_GUARD_NOT_INSTALLED")?;
        let admission = match guard.require(request.input().period.into(), block_rlp)? {
            Ok(admission) => admission,
            Err(refusal) => return Ok(Err(refusal)),
        };
        if let Err(refusal) = guard.check_vote(
            &admission,
            request.input().period.into(),
            request.input().block_hash,
        )? {
            return Ok(Err(refusal));
        }
        let signing = self.prepare_state_vote_signing_inner(final_chain, request, vrf_proof)?;
        Ok(Ok((admission, signing)))
    }

    pub(crate) fn prepare_state_vote_signing_inner(
        &self,
        final_chain: &FinalChain,
        request: PbftVoteVrfRequest,
        vrf_proof: Vec<u8>,
    ) -> Result<Option<PbftVoteSigningRequest>> {
        let kind = request.input().vote_type;
        let result = self.state_vote_selection(final_chain, request, vrf_proof);
        // The proposal action screens proposer eligibility before preparing its signing digest.
        if kind != PbftVoteType::Propose {
            self.record_selection(
                kind,
                result
                    .as_ref()
                    .map_or(VoteSelectionOutcome::Unavailable, |(_, outcome)| *outcome),
            );
        }
        result.map(|(signing, _)| signing)
    }

    fn state_vote_selection(
        &self,
        final_chain: &FinalChain,
        request: PbftVoteVrfRequest,
        vrf_proof: Vec<u8>,
    ) -> Result<(Option<PbftVoteSigningRequest>, VoteSelectionOutcome)> {
        let vrf_proof: [u8; rustaxa_vdf::vrf::VRF_PROOF_BYTES] = vrf_proof
            .try_into()
            .map_err(|_| anyhow::anyhow!("PBFT_VOTE_GENERATION_INVALID_VRF_PROOF_LENGTH"))?;
        let dpos_period = request
            .input()
            .period
            .checked_sub(1)
            .ok_or_else(|| anyhow::anyhow!("PBFT_VOTE_GENERATION_PERIOD_UNDERFLOW"))?;
        let voter_dpos_vote_count = final_chain
            .pbft_dpos_eligible_vote_count(dpos_period, request.input().voter.0)
            .map_err(|err| anyhow::anyhow!("PBFT_FINAL_CHAIN_ADDRESS_FACT_UNAVAILABLE: {err}"))?
            .ok_or_else(|| anyhow::anyhow!("PBFT_FINAL_CHAIN_ADDRESS_FACT_FUTURE_PERIOD"))?;
        let total_dpos_vote_count = if voter_dpos_vote_count == 0 {
            0
        } else {
            final_chain
                .pbft_dpos_eligible_total_vote_count(dpos_period)
                .map_err(|err| {
                    anyhow::anyhow!("PBFT_FINAL_CHAIN_TOTAL_VOTES_FACT_UNAVAILABLE: {err}")
                })?
                .ok_or_else(|| anyhow::anyhow!("PBFT_FINAL_CHAIN_TOTAL_VOTES_FACT_FUTURE_PERIOD"))?
        };
        let signing = prepare_pbft_vote_signing(
            request,
            vrf_proof,
            PbftVoteWeightFacts {
                voter_dpos_vote_count,
                total_dpos_vote_count,
                committee_size: self.committee_size,
                number_of_proposers: self.number_of_proposers,
            },
        )?;
        let outcome = if signing.is_some() {
            VoteSelectionOutcome::Selected
        } else if voter_dpos_vote_count == 0 {
            VoteSelectionOutcome::ZeroStake
        } else if total_dpos_vote_count == 0 {
            VoteSelectionOutcome::ZeroTotal
        } else {
            VoteSelectionOutcome::ZeroWeight
        };
        Ok((signing, outcome))
    }

    /// Admits one generated state vote without publishing its task-level marker.
    ///
    /// Committee, quorum, replay, slashing, and live cursor facts remain behind
    /// this root task. The caller must finish every local signer and transport
    /// leaf before invoking [`Self::commit_state_vote_task`].
    pub fn admit_state_vote(
        &self,
        final_chain: &FinalChain,
        task: &crate::consensus_state_actions::ConsensusStateVoteTask,
        generated: &PbftGeneratedVote,
        slashing_submitters: &[SlashingSubmitterIdentity],
    ) -> Result<PbftVoteAdmissionWithSlashingResult> {
        self.admit_state_vote_with_slashing_resolver(final_chain, task, generated, || {
            Ok(slashing_submitters.to_vec())
        })
    }

    /// Admits one generated state vote and resolves external slashing account
    /// facts only after admission confirms a double-vote conflict.
    ///
    /// The resolver is invoked at most once. Ordinary, empty, duplicate, and
    /// rejected admissions never invoke it. A confirmed conflict propagates a
    /// resolver error without fabricating a slashing transaction effect.
    pub fn admit_state_vote_with_slashing_resolver(
        &self,
        final_chain: &FinalChain,
        task: &crate::consensus_state_actions::ConsensusStateVoteTask,
        generated: &PbftGeneratedVote,
        resolve_slashing_submitters: impl FnOnce() -> Result<Vec<SlashingSubmitterIdentity>>,
    ) -> Result<PbftVoteAdmissionWithSlashingResult> {
        self.require_unguarded_historical_vote(task.period, task.block_hash)?;
        anyhow::ensure!(
            generated.period == task.period
                && generated.round == task.round
                && generated.step == task.step
                && generated.vote_type == task.vote_type
                && generated.block_hash == task.block_hash,
            "CONSENSUS_STATE_VOTE_TASK_IDENTITY_MISMATCH"
        );
        let threshold = task.period.checked_sub(1).and_then(|period| {
            self.public_vote_threshold(final_chain, period, task.vote_type)
                .ok()
                .filter(|plan| {
                    plan.status == PbftTwoTPlusOneThresholdStatus::Available && plan.has_threshold
                })
                .map(|plan| plan.threshold)
        });
        self.admit_and_persist_local_generated_vote_with_slashing_resolver(
            final_chain,
            &generated.vote_rlp,
            PbftVoteAdmissionValidationRequest {
                strict_vrf: true,
                committee_size: self.committee_size,
                number_of_proposers: self.number_of_proposers,
                has_preverified_weight: generated.has_weight,
                preverified_weight: generated.weight,
            },
            PbftVoteEventFactFlags {
                vote_already_known: false,
                carries_proposed_block: !task.proposed_block_rlp.is_empty(),
                valid_stale_reward_vote: false,
            },
            PbftVoteProgressContext {
                current_period: task.period,
                current_round: task.round,
                max_future_period_delta: 0,
                two_t_plus_one_threshold: threshold,
                require_proposed_block_sidecar: !task.proposed_block_rlp.is_empty(),
                slashing_enabled: self.slashing_enabled,
            },
            resolve_slashing_submitters,
        )
    }

    /// Publishes the task-level marker after all local wallets completed.
    ///
    /// Callers invoke this exactly once after every staged VRF/signing,
    /// admission, and transport leaf for the task succeeded. A failure before
    /// this call leaves the task retryable and cannot suppress later wallets.
    pub fn commit_state_vote_task(
        &self,
        task: &crate::consensus_state_actions::ConsensusStateVoteTask,
    ) -> Result<()> {
        use crate::consensus_state_actions::ConsensusStateVoteCommit;
        match task.commit {
            ConsensusStateVoteCommit::SaveCertVotedBlock
            | ConsensusStateVoteCommit::MarkNextVotedValue => {
                ensure!(
                    !task.block_hash.is_zero(),
                    "CONSENSUS_STATE_VALUE_COMMIT_REQUIRES_BLOCK"
                );
            }
            ConsensusStateVoteCommit::MarkNextVotedNull => {
                ensure!(
                    task.block_hash.is_zero(),
                    "CONSENSUS_STATE_NULL_COMMIT_REQUIRES_NULL"
                );
            }
            ConsensusStateVoteCommit::None => {}
        }
        self.require_unguarded_historical_vote(task.period, task.block_hash)?;
        match task.commit {
            crate::consensus_state_actions::ConsensusStateVoteCommit::None => {}
            crate::consensus_state_actions::ConsensusStateVoteCommit::SaveCertVotedBlock => {
                anyhow::ensure!(
                    !task.proposed_block_rlp.is_empty() && task.block_hash != H256::zero(),
                    "CONSENSUS_STATE_VOTE_CERT_BLOCK_MISSING"
                );
                self.save_cert_voted_block_in_round(
                    task.period,
                    u32::try_from(task.round)
                        .map_err(|_| anyhow::anyhow!("CONSENSUS_STATE_VOTE_ROUND_OVERFLOW"))?,
                    task.block_hash,
                    &task.proposed_block_rlp,
                )?;
            }
            crate::consensus_state_actions::ConsensusStateVoteCommit::MarkNextVotedValue => {
                self.apply_next_voted_status(2)?;
            }
            crate::consensus_state_actions::ConsensusStateVoteCommit::MarkNextVotedNull => {
                self.apply_next_voted_status(3)?;
            }
        }
        Ok(())
    }
}
