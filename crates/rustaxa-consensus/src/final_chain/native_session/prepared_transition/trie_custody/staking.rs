//! Principal and reward movements for delegation and redelegation.
use super::*;

struct Withdrawal {
    address: Address,
    validator: Validator,
    rewards: Rewards,
    delegation: Delegation,
}

impl Call<'_> {
    pub(super) fn delegate(&mut self, address: Address, bytes: &[u8]) -> CallResult<Vec<u8>> {
        let (mut validator, mut rewards) = self.validator(address)?;
        if bytes.len() > 32 {
            return Err(DposContractError::ValidatorsMaxStakeExceeded.into());
        }
        let amount = U256::from_big_endian(bytes);
        if validator
            .stake
            .checked_add(amount)
            .is_none_or(|sum| sum > self.config.validator_maximum_stake)
        {
            return Err(DposContractError::ValidatorsMaxStakeExceeded.into());
        }
        let delegation = Delegation::read(&mut self.trace, address, self.caller)?;
        if delegation.is_none() && amount < self.config.minimum_deposit {
            return Err(DposContractError::InsufficientDelegation.into());
        }
        let node = self.node(address, &mut validator, &mut rewards)?;
        self.add_stake(address, &mut validator, &rewards, node, delegation, amount)?;
        self.delta.delegated += BigInt::from(BigUint::from_bytes_be(bytes));
        self.log(dpos_delegated_log(self.caller, address, amount))?;
        Ok(Vec::new())
    }

    pub(super) fn add_stake(
        &mut self,
        address: Address,
        validator: &mut Validator,
        rewards: &Rewards,
        mut node: settlement::RewardNode,
        delegation: Option<Delegation>,
        amount: U256,
    ) -> NativeResult<()> {
        let period = self.period.as_u64();
        if let Some(mut existing) = delegation {
            self.claim(address, &existing, &node)?;
            existing.stake = existing
                .stake
                .checked_add(amount)
                .ok_or_else(|| raw_integrity("delegation", "stake overflow"))?;
            existing.cursor = period;
            existing.save(&mut self.trace, address, self.caller)?;
        } else {
            Delegation {
                stake: amount,
                cursor: period,
            }
            .create(&mut self.trace, address, self.caller)?;
        }
        let before = validator.stake;
        validator.stake = before
            .checked_add(amount)
            .ok_or_else(|| raw_integrity("validator", "stake overflow"))?;
        self.change_votes(before, validator.stake)?;
        node.count = node.count.wrapping_add(1);
        settlement::save_node(&mut self.trace, address, period, &node)?;
        let magnolia = self.magnolia();
        validator.save(&mut self.trace, address, magnolia)?;
        rewards.save(&mut self.trace, address)
    }

    fn withdrawal(
        &mut self,
        address: Address,
        validator: Validator,
        rewards: Rewards,
        amount: U256,
    ) -> CallResult<Withdrawal> {
        let delegation = Delegation::read(&mut self.trace, address, self.caller)?
            .ok_or(DposContractError::NonExistentDelegation)?;
        let remaining = delegation
            .stake
            .checked_sub(amount)
            .ok_or(DposContractError::InsufficientDelegation)?;
        if !remaining.is_zero() && remaining < self.config.minimum_deposit {
            return Err(DposContractError::InsufficientDelegation.into());
        }
        Ok(Withdrawal {
            address,
            validator,
            rewards,
            delegation,
        })
    }

    fn remove_stake(
        &mut self,
        withdrawal: Withdrawal,
        amount: U256,
        queued: bool,
    ) -> NativeResult<()> {
        let Withdrawal {
            address,
            mut validator,
            mut rewards,
            mut delegation,
        } = withdrawal;
        let period = self.period.as_u64();
        let mut node = self.node(address, &mut validator, &mut rewards)?;
        self.claim(address, &delegation, &node)?;
        delegation.stake -= amount;
        let before = validator.stake;
        validator.stake = before
            .checked_sub(amount)
            .ok_or_else(|| raw_integrity("validator", "stake below withdrawn amount"))?;
        if queued {
            validator.undelegations = validator.undelegations.wrapping_add(1);
        }
        if delegation.stake.is_zero() {
            Delegation::remove(&mut self.trace, address, self.caller)?;
        } else {
            delegation.cursor = period;
            node.count = node.count.wrapping_add(1);
            delegation.save(&mut self.trace, address, self.caller)?;
        }
        let magnolia = self.magnolia();
        let empty = validator.stake.is_zero() && rewards.commission == BigUint::default();
        if empty && (!magnolia || (!queued && validator.undelegations == 0)) {
            settlement::delete_validator_rows(&mut self.trace, address)?;
            self.trace.put(
                DPOS_CONTRACT_ADDRESS,
                custody::reward_node_key(address, period),
                Vec::new(),
            )?;
        } else if empty && !queued {
            if self.owner.ficus_active_at(self.period) {
                validator.save(&mut self.trace, address, magnolia)?;
            }
        } else {
            settlement::save_node(&mut self.trace, address, period, &node)?;
            validator.save(&mut self.trace, address, magnolia)?;
            rewards.save(&mut self.trace, address)?;
        }
        self.change_votes(before, validator.stake)
    }

    pub(super) fn undelegate(
        &mut self,
        address: Address,
        amount: U256,
        v2: bool,
    ) -> CallResult<Vec<u8>> {
        if !v2 && self.queue(address, None).exists(&mut self.trace)? {
            return Err(DposContractError::ExistentUndelegation.into());
        }
        let (validator, rewards) = self.validator(address)?;
        let withdrawal = self.withdrawal(address, validator, rewards, amount)?;
        self.remove_stake(withdrawal, amount, true)?;
        self.delta.delegated -= BigInt::from(BigUint::from_bytes_be(&amount.to_big_endian()));
        let lock = if self.owner.is_on_cornus(self.period) || self.owner.cacti_active(self.period) {
            self.owner.dpos_delegation_locking_period(self.period)
        } else {
            u64::from(self.config.delegation_locking_period)
        };
        let unlock = self.period.as_u64().wrapping_add(lock);
        let id = Queue::create(&mut self.trace, self.caller, address, amount, unlock, v2)?;
        match id {
            Some(id) => {
                self.log(dpos_undelegated_v2_log(self.caller, address, id, amount))?;
                Ok(U256::from(id).to_big_endian().to_vec())
            }
            None => {
                self.log(dpos_undelegated_log(self.caller, address, amount))?;
                Ok(Vec::new())
            }
        }
    }

    pub(super) fn redelegate(
        &mut self,
        from: Address,
        to: Address,
        amount: U256,
    ) -> CallResult<Vec<u8>> {
        if self.period > self.owner.rewards_config.fix_redelegate_block_num && from == to {
            return Err(DposContractError::SameValidator.into());
        }
        if self.owner.aspen_part_two_active(self.period) && amount.is_zero() {
            return Err(DposContractError::InvalidRedelegation.into());
        }
        let (source, source_rewards) = self.validator(from)?;
        let (mut target, mut target_rewards) = self.validator(to)?;
        let cap = self.config.validator_maximum_stake;
        if !cap.is_zero() && target.stake.checked_add(amount).is_none_or(|sum| sum > cap) {
            return Err(DposContractError::ValidatorsMaxStakeExceeded.into());
        }
        let withdrawal = self.withdrawal(from, source, source_rewards, amount)?;
        self.remove_stake(withdrawal, amount, false)?;
        let node = self.node(to, &mut target, &mut target_rewards)?;
        let delegated = Delegation::read(&mut self.trace, to, self.caller)?;
        self.add_stake(to, &mut target, &target_rewards, node, delegated, amount)?;
        self.log(dpos_redelegated_log(self.caller, from, to, amount))?;
        Ok(Vec::new())
    }
}
