//! Applies native reads and computes delayed DPoS eligibility with slashing.

use super::*;

impl FinalChain {
    pub(super) fn slashing_is_jailed(
        &self,
        snapshot: &DposSnapshot,
        block_number: FinalChainBlockNumber,
        validator: [u8; 20],
    ) -> bool {
        self.magnolia_active(block_number)
            && snapshot
                .slashing_jail_blocks
                .get(&validator)
                .is_some_and(|jail_block| *jail_block >= block_number.as_u64())
    }

    pub(super) fn dpos_effective_vote_count(
        &self,
        snapshot: &DposSnapshot,
        block_number: FinalChainBlockNumber,
        validator: [u8; 20],
    ) -> u64 {
        if self.cacti_active(block_number)
            && self.slashing_is_jailed(snapshot, block_number, validator)
        {
            return 0;
        }
        *snapshot.vote_counts.get(&validator).unwrap_or(&0)
    }

    /// Applies the legacy `isValidatorEligible(address)` threshold and jail rules.
    ///
    /// Eligibility is a stake-threshold predicate, not an alias for nonzero
    /// vote count. The caller supplies the delayed reader block so hardfork and
    /// jail-expiry behavior is evaluated against the same state as stake.
    pub(super) fn dpos_validator_is_eligible(
        &self,
        snapshot: &DposSnapshot,
        block_number: FinalChainBlockNumber,
        validator: [u8; 20],
    ) -> bool {
        if self.cacti_active(block_number)
            && self.slashing_is_jailed(snapshot, block_number, validator)
        {
            return false;
        }
        let stake = snapshot
            .total_stakes
            .get(&validator)
            .map(StoredDposTokenAmount::as_u256)
            .unwrap_or_default();
        stake >= self.dpos_eligibility_balance_threshold.as_u256()
    }

    /// Executes one decoded fixed-gas DPoS eligibility read against a frozen snapshot.
    ///
    /// Valid reads return a single ABI word without logs or mutation. Recognized
    /// selectors with malformed address calldata return a contract failure so
    /// the transaction layer can retain the selector's action gas.
    pub(super) fn apply_dpos_eligibility_read(
        &self,
        snapshot: &DposSnapshot,
        effective_block: FinalChainBlockNumber,
        transaction: DposTransaction,
    ) -> Result<DposApplyOutcome, anyhow::Error> {
        Ok(match transaction {
            DposTransaction::IsValidatorEligible(Ok(validator)) => {
                DposApplyOutcome::success_with_return(
                    abi_word_from_bool(self.dpos_validator_is_eligible(
                        snapshot,
                        effective_block,
                        validator,
                    ))
                    .to_vec(),
                )
            }
            DposTransaction::GetTotalEligibleVotesCount => DposApplyOutcome::success_with_return(
                abi_word_from_u64(self.dpos_effective_total_vote_count(snapshot, effective_block)?)
                    .to_vec(),
            ),
            DposTransaction::GetValidatorEligibleVotesCount(Ok(validator)) => {
                DposApplyOutcome::success_with_return(
                    abi_word_from_u64(self.dpos_effective_vote_count(
                        snapshot,
                        effective_block,
                        validator,
                    ))
                    .to_vec(),
                )
            }
            DposTransaction::IsValidatorEligible(Err(_))
            | DposTransaction::GetValidatorEligibleVotesCount(Err(_)) => {
                DposApplyOutcome::contract_failure()
            }
            _ => anyhow::bail!("non-eligibility transaction routed to eligibility reader"),
        })
    }

    pub(super) fn eligibility_policy(
        &self,
        period: FinalChainBlockNumber,
    ) -> crate::native_session::frozen_eligibility::EligibilityPolicy {
        use crate::native_session::frozen_eligibility::EligibilityPolicy;
        EligibilityPolicy {
            period: period.as_u64(),
            cacti: self.cacti_active(period),
            magnolia: self.magnolia_active(period),
            aspen: period >= self.rewards_config.aspen_part_one_period,
            threshold: self.dpos_eligibility_balance_threshold.as_u256(),
            step: self.dpos_vote_eligibility_balance_step.as_u256(),
            maximum: self.dpos_validator_maximum_stake.as_u256(),
        }
    }

    pub(super) fn apply_physical_eligibility_read(
        &self,
        view: &crate::native_session::frozen_eligibility::FrozenEligibility,
        period: FinalChainBlockNumber,
        transaction: DposTransaction,
    ) -> Result<DposApplyOutcome, anyhow::Error> {
        let policy = self.eligibility_policy(period);
        Ok(match transaction {
            DposTransaction::IsValidatorEligible(Ok(validator)) => {
                DposApplyOutcome::success_with_return(
                    abi_word_from_bool(view.state.eligible(validator, &policy)?).to_vec(),
                )
            }
            DposTransaction::GetValidatorEligibleVotesCount(Ok(validator)) => {
                DposApplyOutcome::success_with_return(
                    abi_word_from_u64(view.state.validator_votes(validator, &policy)?).to_vec(),
                )
            }
            DposTransaction::GetTotalEligibleVotesCount => DposApplyOutcome::success_with_return(
                abi_word_from_u64(view.state.total_votes(&policy)?).to_vec(),
            ),
            DposTransaction::IsValidatorEligible(Err(_))
            | DposTransaction::GetValidatorEligibleVotesCount(Err(_)) => {
                DposApplyOutcome::contract_failure()
            }
            _ => anyhow::bail!("FINAL_CHAIN_DELAYED_QUERY_KIND"),
        })
    }

    /// Executes `getTotalDelegation(address)` against live block-local DPoS state.
    ///
    /// Valid reads return one ABI `uint256` without logs or mutation. A malformed
    /// address is an expected contract failure with zero action gas; persisted
    /// ledger corruption remains a hard execution error so a node cannot publish
    /// an invented principal total.
    pub(super) fn apply_dpos_total_delegation_read(
        &self,
        snapshot: &DposSnapshot,
        delegator: std::result::Result<[u8; 20], String>,
    ) -> Result<DposApplyOutcome, anyhow::Error> {
        Ok(match delegator {
            Ok(delegator) => DposApplyOutcome::success_with_return(
                Self::encode_dpos_total_delegation_from_snapshot(snapshot, delegator)?,
            ),
            Err(_) => DposApplyOutcome::contract_failure(),
        })
    }

    /// Executes a fixed-gas singleton read against the live block-local DPoS state.
    ///
    /// Unlike eligibility reads, these methods intentionally observe mutations
    /// from earlier transactions in the same block. Expected decode and
    /// missing-record failures are returned as contract outcomes.
    pub(super) fn apply_dpos_fixed_singleton_read(
        &self,
        snapshot: &DposSnapshot,
        block_number: FinalChainBlockNumber,
        transaction: DposTransaction,
    ) -> Result<DposApplyOutcome, anyhow::Error> {
        Ok(match transaction {
            DposTransaction::GetValidator(Ok(validator)) => {
                match self.encode_dpos_validator_from_snapshot(snapshot, block_number, validator)? {
                    Some(output) => DposApplyOutcome::success_with_return(output),
                    None => DposApplyOutcome::contract_failure(),
                }
            }
            DposTransaction::GetValidator(Err(_)) => DposApplyOutcome::contract_failure(),
            DposTransaction::GetUndelegationV2(_) if !self.is_on_cornus(block_number) => {
                DposApplyOutcome::contract_failure()
            }
            DposTransaction::GetUndelegationV2(Ok(read)) => {
                match Self::encode_dpos_undelegation_v2_from_snapshot(
                    snapshot,
                    read.delegator,
                    read.validator,
                    read.id,
                )? {
                    Some(output) => DposApplyOutcome::success_with_return(output),
                    None => DposApplyOutcome::contract_failure(),
                }
            }
            DposTransaction::GetUndelegationV2(Err(_)) => DposApplyOutcome::contract_failure(),
            _ => anyhow::bail!("non-singleton transaction routed to singleton reader"),
        })
    }

    /// Executes one validator-page read against the live block-local DPoS state.
    ///
    /// Expected ABI failures become status-zero contract outcomes. Successful
    /// reads return ABI bytes without logs or state mutation; snapshot
    /// inconsistencies and encoding faults remain hard execution errors.
    pub(super) fn apply_dpos_validator_page_read(
        &self,
        snapshot: &DposSnapshot,
        block_number: FinalChainBlockNumber,
        transaction: DposTransaction,
    ) -> Result<DposApplyOutcome, anyhow::Error> {
        Ok(match transaction {
            DposTransaction::GetValidators(Ok(batch)) => DposApplyOutcome::success_with_return(
                self.encode_dpos_validators_from_snapshot(snapshot, batch, block_number)?,
            ),
            DposTransaction::GetValidators(Err(_)) => DposApplyOutcome::contract_failure(),
            DposTransaction::GetValidatorsFor(Ok(read)) => DposApplyOutcome::success_with_return(
                self.encode_dpos_validators_for_from_snapshot(
                    snapshot,
                    read.owner,
                    read.batch,
                    block_number,
                )?,
            ),
            DposTransaction::GetValidatorsFor(Err(_)) => DposApplyOutcome::contract_failure(),
            _ => anyhow::bail!("non-validator-page transaction routed to page reader"),
        })
    }

    /// Executes one undelegation-page read against live block-local custody state.
    ///
    /// V1 exists throughout history and retains the legacy one-read minimum gas.
    /// V2 remains unavailable before Cornus and, once active, prices the exact
    /// validator-group, ID, and request-object traversal. Expected ABI failures
    /// become status-zero outcomes; successful reads return ABI bytes without
    /// logs, reward changes, principal release, or other snapshot mutation.
    pub(super) fn apply_dpos_undelegation_page_read(
        &self,
        snapshot: &DposSnapshot,
        block_number: FinalChainBlockNumber,
        transaction: DposTransaction,
    ) -> Result<DposApplyOutcome, anyhow::Error> {
        Ok(match transaction {
            DposTransaction::GetUndelegations(Ok(read)) => DposApplyOutcome::success_with_return(
                self.encode_dpos_undelegations_from_snapshot(snapshot, read.delegator, read.batch)?,
            ),
            DposTransaction::GetUndelegations(Err(_)) => DposApplyOutcome::contract_failure(),
            DposTransaction::GetUndelegationsV2(_) if !self.is_on_cornus(block_number) => {
                DposApplyOutcome::contract_failure()
            }
            DposTransaction::GetUndelegationsV2(Ok(read)) => DposApplyOutcome::success_with_return(
                self.encode_dpos_undelegations_v2_from_snapshot(
                    snapshot,
                    read.delegator,
                    read.batch,
                )?,
            ),
            DposTransaction::GetUndelegationsV2(Err(_)) => DposApplyOutcome::contract_failure(),
            _ => anyhow::bail!("non-undelegation-page transaction routed to page reader"),
        })
    }

    /// Executes one delegation-page read against the live block-local DPoS state.
    ///
    /// Successful reads return ABI bytes without logs or state mutation.
    /// Expected ABI failures become status-zero outcomes; malformed principal
    /// rows remain hard execution errors to keep snapshot corruption visible.
    pub(super) fn apply_dpos_delegation_page_read(
        &self,
        snapshot: &DposSnapshot,
        transaction: DposTransaction,
    ) -> Result<DposApplyOutcome, anyhow::Error> {
        Ok(match transaction {
            DposTransaction::GetDelegations(Ok(read)) => DposApplyOutcome::success_with_return(
                self.encode_dpos_delegations_from_snapshot(snapshot, read.delegator, read.batch)?,
            ),
            DposTransaction::GetDelegations(Err(_)) => DposApplyOutcome::contract_failure(),
            _ => anyhow::bail!("non-delegation-page transaction routed to delegation page reader"),
        })
    }

    pub(super) fn dpos_effective_total_vote_count(
        &self,
        snapshot: &DposSnapshot,
        _block_number: FinalChainBlockNumber,
    ) -> Result<u64, anyhow::Error> {
        let mut total = snapshot.total_vote_count;
        for validator in &snapshot.slashing_jailed_validators {
            total = total
                .checked_sub(*snapshot.vote_counts.get(validator).unwrap_or(&0))
                .ok_or_else(|| anyhow::anyhow!("DPoS jailed vote subtraction underflow"))?;
        }
        Ok(total)
    }

    pub(super) fn dpos_delegation_locking_period(
        &self,
        block_number: FinalChainBlockNumber,
    ) -> u64 {
        if block_number >= self.dpos_cacti_period {
            self.dpos_cacti_delegation_locking_period
        } else if self.is_on_cornus(block_number) {
            self.dpos_cornus_delegation_locking_period
        } else {
            self.dpos_delegation_locking_period
        }
    }
}
