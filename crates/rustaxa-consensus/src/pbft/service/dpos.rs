//! Collects native DPoS facts and proposer sortition results.

use super::*;

impl PbftService {
    /// Validates local proposer sortition identity/keys and resolves DPoS facts.
    ///
    /// Request validation happens before any FinalChain read. The method resolves
    /// DPoS facts in the original bridge order and returns typed status results
    /// when lookup outcomes are future/invalid. Identity and VRF errors precede
    /// period conversion; infrastructure lookup failures are returned as errors.
    pub fn generate_and_validate_proposer_sortition(
        &self,
        final_chain: &FinalChain,
        request: PbftProposerSortitionRequest,
    ) -> Result<PbftProposerSortitionResult> {
        let request = prepare_and_validate_pbft_proposer_sortition_request(request)?;
        let dpos_period = request
            .pbft_period()
            .checked_sub(1)
            .ok_or_else(|| anyhow::anyhow!("PBFT_PROPOSER_SORTITION_PERIOD_UNDERFLOW"))?;

        let voter_dpos_vote_count =
            match final_chain.pbft_dpos_eligible_vote_count(dpos_period, request.voter().0) {
                Ok(Some(votes)) => votes,
                Ok(None) => {
                    return Ok(PbftProposerSortitionResult::rejected(
                        crate::pbft_vote_validation::PbftProposerSortitionStatus::FutureDposState,
                    ));
                }
                Err(err) => {
                    anyhow::bail!("PBFT_FINAL_CHAIN_ADDRESS_FACT_UNAVAILABLE: {err}")
                }
            };

        if voter_dpos_vote_count == 0 {
            return Ok(PbftProposerSortitionResult::rejected(
                crate::pbft_vote_validation::PbftProposerSortitionStatus::ZeroStake,
            ));
        }

        let total_dpos_vote_count =
            match final_chain.pbft_dpos_eligible_total_vote_count(dpos_period) {
                Ok(Some(total)) => total,
                Ok(None) => {
                    return Ok(PbftProposerSortitionResult::rejected(
                        crate::pbft_vote_validation::PbftProposerSortitionStatus::FutureDposState,
                    ));
                }
                Err(err) => {
                    anyhow::bail!("PBFT_FINAL_CHAIN_TOTAL_VOTES_FACT_UNAVAILABLE: {err}")
                }
            };

        generate_and_validate_proposer_sortition_with_prepared_request(
            request,
            voter_dpos_vote_count,
            total_dpos_vote_count,
        )
    }

    /// Completes public-identity proposer sortition using native DPoS policy.
    pub fn complete_public_proposer_sortition(
        &self,
        final_chain: &FinalChain,
        request: crate::pbft_vote_validation::PbftPublicProposerVrfRequest,
        proof: Vec<u8>,
    ) -> Result<PbftProposerSortitionResult> {
        let result = self.public_proposer_selection(final_chain, request, proof);
        use crate::pbft_vote_validation::PbftProposerSortitionStatus as Status;
        let outcome = match result.as_ref().map(|screen| screen.status) {
            Ok(Status::Valid) => VoteSelectionOutcome::Selected,
            Ok(Status::ZeroWeight) => VoteSelectionOutcome::ZeroWeight,
            Ok(Status::ZeroStake) => VoteSelectionOutcome::ZeroStake,
            Ok(Status::ZeroTotalDpos) => VoteSelectionOutcome::ZeroTotal,
            Ok(Status::FutureDposState | Status::Pending | Status::UnknownError) | Err(_) => {
                VoteSelectionOutcome::Unavailable
            }
        };
        self.record_selection(PbftVoteType::Propose, outcome);
        result
    }

    fn public_proposer_selection(
        &self,
        final_chain: &FinalChain,
        request: crate::pbft_vote_validation::PbftPublicProposerVrfRequest,
        proof: Vec<u8>,
    ) -> Result<PbftProposerSortitionResult> {
        let proof: [u8; rustaxa_vdf::vrf::VRF_PROOF_BYTES] = proof
            .try_into()
            .map_err(|_| anyhow::anyhow!("PBFT_PROPOSER_SORTITION_INVALID_VRF_PROOF_LENGTH"))?;
        let dpos_period = request
            .pbft_period()
            .checked_sub(1)
            .ok_or_else(|| anyhow::anyhow!("PBFT_PROPOSER_SORTITION_PERIOD_UNDERFLOW"))?;
        let voter = final_chain
            .pbft_dpos_eligible_vote_count(dpos_period, request.voter().0)?
            .ok_or_else(|| anyhow::anyhow!("PBFT_FINAL_CHAIN_ADDRESS_FACT_FUTURE_PERIOD"))?;
        let total = if voter == 0 {
            0
        } else {
            final_chain
                .pbft_dpos_eligible_total_vote_count(dpos_period)?
                .ok_or_else(|| anyhow::anyhow!("PBFT_FINAL_CHAIN_TOTAL_VOTES_FACT_FUTURE_PERIOD"))?
        };
        crate::pbft_vote_validation::complete_public_proposer_sortition(
            request,
            proof,
            voter,
            total,
            self.number_of_proposers,
        )
    }

    /// Collects one PBFT-period total DPoS-vote fact through FinalChain.
    ///
    /// The current FinalChain head is sampled first as a diagnostic value; it is
    /// not an atomic snapshot with the subsequent period lookup. Ready totals are
    /// typed data, while future or failed/corrupt lookups are typed unavailable
    /// facts. Only failure to sample the diagnostic head returns an error.
    ///
    /// The sampled head is returned for diagnostics and is not atomically tied to
    /// the sub-reads for `request.period`.
    pub fn collect_dpos_total_vote_count(
        &self,
        final_chain: &FinalChain,
        request: PbftFinalChainDposTotalVoteCountRequest,
    ) -> Result<PbftFinalChainDposTotalVoteCountFacts> {
        let last_block_number = final_chain.last_block_number_typed()?;
        let status = match final_chain.pbft_dpos_eligible_total_vote_count(request.period) {
            Ok(Some(total_vote_count)) => PbftFinalChainFact::Ready(total_vote_count),
            Ok(None) => PbftFinalChainFact::Unavailable {
                error_code: "PBFT_FINAL_CHAIN_TOTAL_VOTES_FUTURE_PERIOD".to_string(),
            },
            Err(err) => PbftFinalChainFact::Unavailable {
                error_code: format!("PBFT_FINAL_CHAIN_TOTAL_VOTES_UNAVAILABLE: {err}"),
            },
        };

        Ok(PbftFinalChainDposTotalVoteCountFacts {
            status,
            last_block_number,
        })
    }

    /// Collects one ordered wallet-subset aggregate DPoS vote fact through
    /// FinalChain.
    ///
    /// The head is sampled first for diagnostics. Addresses retain caller order
    /// and duplicates, and counts use legacy wrapping `u64` addition.
    ///
    /// Before any FinalChain address lookup, `eligible_wallet_period` must match
    /// the requested `period`. A mismatch is a deterministic, non-error short
    /// circuit with typed unavailable status and `eligible_wallet_period_ready =
    /// false`. When ready, an empty subset returns ready zero without a period
    /// lookup.
    ///
    /// Future or failed/corrupt lookups are typed unavailable facts; head-sampling
    /// failure is an error.
    ///
    /// The sampled head is returned for diagnostics and is not atomically tied to
    /// the sub-reads for this request's address list.
    pub fn collect_dpos_wallet_aggregate_vote_count(
        &self,
        final_chain: &FinalChain,
        request: PbftFinalChainDposWalletAggregateVoteCountRequest,
    ) -> Result<PbftFinalChainDposWalletAggregateVoteCountFacts> {
        let last_block_number = final_chain.last_block_number_typed()?;
        let addresses: Vec<[u8; 20]> = request.addresses.iter().map(|address| address.0).collect();
        let status = if request.eligible_wallet_period != request.period {
            PbftFinalChainFact::Unavailable {
                error_code: "PBFT_FINAL_CHAIN_WALLET_AGGREGATE_PERIOD_MISMATCH".to_string(),
            }
        } else if addresses.is_empty() {
            PbftFinalChainFact::Ready(0)
        } else {
            match final_chain.pbft_dpos_eligible_wallet_vote_counts(request.period, &addresses) {
                Ok(Some(votes)) => {
                    let aggregate_vote_count = votes
                        .iter()
                        .fold(0_u64, |total, vote| total.wrapping_add(vote.vote_count));
                    PbftFinalChainFact::Ready(aggregate_vote_count)
                }
                Ok(None) => PbftFinalChainFact::Unavailable {
                    error_code: "PBFT_FINAL_CHAIN_WALLET_VOTES_FUTURE_PERIOD".to_string(),
                },
                Err(err) => PbftFinalChainFact::Unavailable {
                    error_code: format!("PBFT_FINAL_CHAIN_WALLET_VOTES_UNAVAILABLE: {err}"),
                },
            }
        };

        Ok(PbftFinalChainDposWalletAggregateVoteCountFacts {
            status,
            last_block_number,
            eligible_wallet_period_ready: request.eligible_wallet_period == request.period,
        })
    }

    /// Collects one-wallet DPoS eligibility through FinalChain.
    ///
    /// The head is sampled first for diagnostics, then the exact period/address
    /// lookup returns a typed vote count. Eligibility is derived from a ready
    /// nonzero count. Future or failed/corrupt lookups are typed unavailable;
    /// head-sampling failure is returned as an error.
    ///
    /// The sampled head is returned for diagnostics and is not atomically tied to
    /// the lookup row for `request.address`.
    pub fn collect_dpos_wallet_eligibility(
        &self,
        final_chain: &FinalChain,
        request: PbftFinalChainDposWalletEligibilityRequest,
    ) -> Result<PbftFinalChainDposWalletEligibilityFacts> {
        let last_block_number = final_chain.last_block_number_typed()?;
        let status =
            match final_chain.pbft_dpos_eligible_vote_count(request.period, request.address.0) {
                Ok(Some(vote_count)) => PbftFinalChainFact::Ready(vote_count),
                Ok(None) => PbftFinalChainFact::Unavailable {
                    error_code: "PBFT_FINAL_CHAIN_ADDRESS_FACT_FUTURE_PERIOD".to_string(),
                },
                Err(err) => PbftFinalChainFact::Unavailable {
                    error_code: format!("PBFT_FINAL_CHAIN_ADDRESS_FACT_UNAVAILABLE: {err}"),
                },
            };

        Ok(PbftFinalChainDposWalletEligibilityFacts {
            status,
            last_block_number,
            address: request.address,
        })
    }

    /// Collects one batch of ordered one-wallet DPoS eligibility facts.
    ///
    /// The diagnostic head is sampled first. Address order and duplicates are
    /// preserved; each lookup has its own typed outcome, and the first unavailable
    /// diagnostic becomes the top-level batch error. Empty batches are ready even
    /// for future periods. Only head-sampling failure returns an error.
    ///
    /// The sampled head is returned for diagnostics and is not atomically tied to
    /// all per-address lookups.
    pub fn collect_dpos_wallet_eligibility_batch(
        &self,
        final_chain: &FinalChain,
        request: PbftFinalChainDposWalletEligibilityBatchRequest,
    ) -> Result<PbftFinalChainDposWalletEligibilityBatchFacts> {
        let last_block_number = final_chain.last_block_number_typed()?;
        let mut address_facts = Vec::with_capacity(request.addresses.len());
        let mut top_error_code = None;

        for address in request.addresses {
            let status = match final_chain.pbft_dpos_eligible_vote_count(request.period, address.0)
            {
                Ok(Some(vote_count)) => PbftFinalChainFact::Ready(vote_count),
                Ok(None) => PbftFinalChainFact::Unavailable {
                    error_code: "PBFT_FINAL_CHAIN_ADDRESS_FACT_FUTURE_PERIOD".to_string(),
                },
                Err(err) => PbftFinalChainFact::Unavailable {
                    error_code: format!("PBFT_FINAL_CHAIN_ADDRESS_FACT_UNAVAILABLE: {err}"),
                },
            };

            if top_error_code.is_none()
                && let PbftFinalChainFact::Unavailable { error_code } = &status
            {
                top_error_code = Some(error_code.clone());
            }

            address_facts.push(PbftFinalChainDposAddressVoteFact { address, status });
        }

        let status = if let Some(error_code) = top_error_code {
            PbftFinalChainFact::Unavailable { error_code }
        } else {
            PbftFinalChainFact::Ready(())
        };

        Ok(PbftFinalChainDposWalletEligibilityBatchFacts {
            status,
            last_block_number,
            address_facts,
        })
    }
}
