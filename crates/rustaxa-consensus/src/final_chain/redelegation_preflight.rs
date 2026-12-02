//! Checks delegation removal and redelegation before state changes.

use super::*;

impl FinalChain {
    /// Classifies V1 ledger-derived undelegation failures before any reward,
    /// account, delegation, stake, vote, or log mutation.
    ///
    /// Missing validators/delegations and business-invalid amounts are normal
    /// contract failures. An aggregate validator stake below an otherwise
    /// valid delegation removal is inconsistent snapshot state and remains a
    /// hard error instead of being hidden behind a status-zero receipt.
    pub(super) fn dpos_delegation_removal_v1_contract_preflight(
        &self,
        snapshot: &DposSnapshot,
        delegator: [u8; 20],
        validator: [u8; 20],
        amount: U256,
    ) -> Result<Option<DposContractError>, anyhow::Error> {
        let Some(stake) = snapshot.total_stakes.get(&validator) else {
            return Ok(Some(DposContractError::NonExistentValidator));
        };
        let Some(current_delegation) = snapshot
            .delegations
            .get(&validator)
            .and_then(|delegations| delegations.get(&delegator))
            .map(StoredDposTokenAmount::as_u256)
        else {
            return Ok(Some(DposContractError::NonExistentDelegation));
        };
        if current_delegation < amount {
            return Ok(Some(DposContractError::InsufficientDelegation));
        }
        if amount > stake.as_u256() {
            anyhow::bail!("Rust FinalChain::finalize DPoS stake underflows on undelegate");
        }
        let remaining = current_delegation - amount;
        if !remaining.is_zero() && remaining < self.dpos_minimum_deposit.as_u256() {
            return Ok(Some(DposContractError::InsufficientDelegation));
        }
        Ok(None)
    }

    /// Classifies V2 ledger-derived undelegation failures before mutation.
    ///
    /// Missing validators/delegations and business-invalid amounts are normal
    /// status-zero outcomes. Aggregate validator stake below an otherwise
    /// valid delegation removal is corrupt snapshot state and remains a hard
    /// error, matching the V1 invariant boundary.
    pub(super) fn dpos_delegation_removal_v2_contract_failure(
        &self,
        snapshot: &DposSnapshot,
        delegator: [u8; 20],
        validator: [u8; 20],
        amount: U256,
    ) -> Result<Option<DposContractError>, anyhow::Error> {
        let Some(stake) = snapshot.total_stakes.get(&validator) else {
            return Ok(Some(DposContractError::NonExistentValidator));
        };
        let current_stake = stake.as_u256();
        let Some(current_delegation) = snapshot
            .delegations
            .get(&validator)
            .and_then(|delegations| delegations.get(&delegator))
            .map(StoredDposTokenAmount::as_u256)
        else {
            return Ok(Some(DposContractError::NonExistentDelegation));
        };
        if current_delegation < amount {
            return Ok(Some(DposContractError::InsufficientDelegation));
        }
        anyhow::ensure!(
            current_stake >= amount,
            "Rust FinalChain::finalize DPoS stake underflows on undelegate V2"
        );
        let remaining = current_delegation - amount;
        if !remaining.is_zero() && remaining < self.dpos_minimum_deposit.as_u256() {
            return Ok(Some(DposContractError::InsufficientDelegation));
        }
        Ok(None)
    }

    /// Classifies legacy `reDelegate` business failures without mutating state.
    ///
    /// The order is consensus-visible because the legacy contract returns the
    /// first matching error. Aggregate source-stake underflow is deliberately
    /// excluded: a delegation larger than its validator aggregate is corrupt
    /// snapshot state and remains a hard finalization error.
    pub(super) fn dpos_redelegate_contract_failure(
        &self,
        snapshot: &DposSnapshot,
        delegator: [u8; 20],
        from: [u8; 20],
        to: [u8; 20],
        amount: U256,
        block_number: FinalChainBlockNumber,
    ) -> Result<Option<DposContractError>, anyhow::Error> {
        if block_number > self.rewards_config.fix_redelegate_block_num && from == to {
            return Ok(Some(DposContractError::SameValidator));
        }
        if self.aspen_part_two_active(block_number) && amount.is_zero() {
            return Ok(Some(DposContractError::InvalidRedelegation));
        }
        let Some(from_stake) = snapshot
            .total_stakes
            .get(&from)
            .map(StoredDposTokenAmount::as_u256)
        else {
            return Ok(Some(DposContractError::NonExistentValidator));
        };
        let Some(to_stake) = snapshot
            .total_stakes
            .get(&to)
            .map(StoredDposTokenAmount::as_u256)
        else {
            return Ok(Some(DposContractError::NonExistentValidator));
        };
        let maximum_stake = self.dpos_validator_maximum_stake.as_u256();
        if !maximum_stake.is_zero() {
            let Some(destination_stake) = to_stake.checked_add(amount) else {
                return Ok(Some(DposContractError::ValidatorsMaxStakeExceeded));
            };
            if destination_stake > maximum_stake {
                return Ok(Some(DposContractError::ValidatorsMaxStakeExceeded));
            }
        } else if to_stake.checked_add(amount).is_none() {
            anyhow::bail!("DPoS redelegation destination stake overflow");
        }
        let Some(from_delegation) = snapshot
            .delegations
            .get(&from)
            .and_then(|delegations| delegations.get(&delegator))
            .map(StoredDposTokenAmount::as_u256)
        else {
            return Ok(Some(DposContractError::NonExistentDelegation));
        };
        if amount > from_delegation {
            return Ok(Some(DposContractError::InsufficientDelegation));
        }
        anyhow::ensure!(
            from_stake >= amount,
            "DPoS redelegation source aggregate stake underflow"
        );
        let remainder = from_delegation - amount;
        if !remainder.is_zero() && remainder < self.dpos_minimum_deposit.as_u256() {
            return Ok(Some(DposContractError::InsufficientDelegation));
        }
        Ok(None)
    }

    /// Returns true when a validator has already executed pre-fix same-validator
    /// redelegation in a persisted or inferable form.
    ///
    /// New snapshots persist complete-history state and an explicit marker set.
    /// Older schemas remain history-incomplete, while markerless current
    /// snapshots are also classified as corrupted whenever validator stake and
    /// summed delegation principal differ in either direction.
    pub(super) fn is_pre_fix_same_validator_redelegate_corrupted(
        &self,
        snapshot: &DposSnapshot,
        validator: [u8; 20],
    ) -> Result<bool, anyhow::Error> {
        if !snapshot.redelegate_same_validator_history_complete
            || snapshot
                .redelegate_same_validator_corruption
                .contains(&validator)
        {
            return Ok(true);
        }
        let current_stake = match snapshot.total_stakes.get(&validator) {
            Some(stake) => stake.as_u256(),
            None => return Ok(false),
        };
        let delegated_principal = snapshot
            .delegations
            .get(&validator)
            .into_iter()
            .flat_map(|delegations| delegations.values())
            .try_fold(U256::zero(), |total, delegation| {
                total
                    .checked_add(delegation.as_u256())
                    .ok_or_else(|| anyhow::anyhow!("DPoS same-validator delegation sum overflow"))
            })?;
        Ok(current_stake != delegated_principal)
    }
}
