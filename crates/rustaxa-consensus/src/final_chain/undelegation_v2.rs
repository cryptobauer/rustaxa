//! Moves stake through the V2 undelegation custody and confirmation path.

use super::*;

impl FinalChain {
    pub(super) fn apply_dpos_undelegate_v2(
        &self,
        snapshot: &mut DposSnapshot,
        accounts: &mut (impl DposAccountPort + ?Sized),
        delegator: [u8; 20],
        validator: [u8; 20],
        amount: Vec<u8>,
        block_number: FinalChainBlockNumber,
    ) -> Result<DposApplyOutcome, anyhow::Error> {
        let remove_amount = u256_from_big_endian(&amount);
        if let Some(contract_error) = self.dpos_delegation_removal_v2_contract_failure(
            snapshot,
            delegator,
            validator,
            remove_amount,
        )? {
            return Ok(DposApplyOutcome::mutation_contract_failure(contract_error));
        }
        let loaded_count = checked_dpos_undelegations_count_for_validator(snapshot, validator)?;
        let loaded_current =
            Self::loaded_full_undelegation_node(snapshot, delegator, validator, remove_amount)?;
        let mut logs = self.remove_dpos_delegation_stake(
            snapshot,
            accounts,
            delegator,
            validator,
            remove_amount,
            RewardIndexRegressionPolicy::Reject,
        )?;
        if !self.magnolia_active(block_number)
            && snapshot
                .total_stakes
                .get(&validator)
                .is_some_and(StoredDposTokenAmount::is_zero)
            && snapshot
                .commission_rewards
                .get(&validator)
                .is_none_or(StoredDposTokenAmount::is_zero)
        {
            remove_dpos_validator(snapshot, validator, true)?;
        } else if let Some((key, loaded)) = loaded_current {
            snapshot
                .reward_reference_graph
                .restore_undelegation_node(key, delegator, loaded)?;
        }
        let id = create_undelegation_v2(
            snapshot,
            delegator,
            validator,
            StoredDposTokenAmount::canonical_u256_after_mutation(remove_amount),
            block_number
                .as_u64()
                .checked_add(self.dpos_delegation_locking_period(block_number))
                .ok_or_else(|| anyhow::anyhow!("DPoS undelegation unlock block overflow"))?,
        )?;
        if snapshot.total_stakes.contains_key(&validator) {
            record_validator_metadata_write(
                snapshot,
                validator,
                self.magnolia_active(block_number),
                loaded_count.wrapping_add(1),
            )?;
        }
        logs.push(dpos_undelegated_v2_log(
            delegator,
            validator,
            id,
            remove_amount,
        )?);
        Ok(DposApplyOutcome::success_with(
            logs,
            abi_word_from_u64(id).to_vec(),
        ))
    }

    pub(super) fn apply_dpos_confirm_undelegate_v2(
        &self,
        snapshot: &mut DposSnapshot,
        accounts: &mut (impl DposAccountPort + ?Sized),
        delegator: [u8; 20],
        validator: [u8; 20],
        id: u64,
        block_number: FinalChainBlockNumber,
    ) -> Result<DposApplyOutcome, anyhow::Error> {
        let Some(entry) = find_undelegation_v2(snapshot, delegator, validator, id).cloned() else {
            return Ok(DposApplyOutcome::mutation_contract_failure(
                DposContractError::NonExistentUndelegation,
            ));
        };
        if entry.block > block_number.as_u64() {
            return Ok(DposApplyOutcome::mutation_contract_failure(
                DposContractError::LockedUndelegation,
            ));
        }
        let amount = entry.amount.as_u256();
        let amount_exact = BigUint::from_bytes_be(&u256_to_big_endian(amount));
        if accounts.account(DPOS_CONTRACT_ADDRESS)?.balance < BigInt::from(amount_exact.clone()) {
            anyhow::bail!("DPoS contract balance insufficient for undelegation V2 confirmation");
        }
        let previous_count = if self.magnolia_active(block_number)
            && snapshot.total_stakes.contains_key(&validator)
        {
            Some(checked_dpos_undelegations_count_for_validator(
                snapshot, validator,
            )?)
        } else {
            None
        };
        remove_undelegation_v2(snapshot, delegator, validator, id);
        if let Some(count) = previous_count {
            set_persisted_undelegations_count(snapshot, validator, count.saturating_sub(1))?;
        }
        if self.magnolia_active(block_number)
            && snapshot.total_stakes.contains_key(&validator)
            && previous_count.map_or_else(
                || dpos_undelegations_count_for_validator(snapshot, validator),
                |count| count.saturating_sub(1),
            ) == 0
            && snapshot
                .total_stakes
                .get(&validator)
                .is_some_and(StoredDposTokenAmount::is_zero)
            && snapshot
                .commission_rewards
                .get(&validator)
                .is_none_or(StoredDposTokenAmount::is_zero)
        {
            remove_dpos_validator(snapshot, validator, false)?;
        }
        if !self.ficus_active_at(block_number)
            && snapshot.total_stakes.contains_key(&validator)
            && let Some(count) = previous_count
        {
            // Go omitted ModifyValidator for the surviving pre-Ficus row.
            set_persisted_undelegations_count(snapshot, validator, count)?;
        }
        if self.ficus_active_at(block_number)
            && snapshot.total_stakes.contains_key(&validator)
            && let Some(count) = previous_count
        {
            record_validator_metadata_write(
                snapshot,
                validator,
                self.magnolia_active(block_number),
                count.saturating_sub(1),
            )?;
        }
        accounts.subtract_balance(DPOS_CONTRACT_ADDRESS, &amount_exact)?;
        accounts
            .add_balance(delegator, &amount_exact)
            .map_err(|error| {
                anyhow::anyhow!("DPoS undelegation V2 confirmation overflow: {error}")
            })?;
        Ok(DposApplyOutcome::success(vec![
            dpos_undelegate_confirmed_v2_log(delegator, validator, id, amount)?,
        ]))
    }

    /// Cancels one Cornus V2 undelegation into the supplied account view.
    ///
    /// Missing queue and validator states are ordered status-zero contract
    /// failures. Success restores or creates the delegation, claims any
    /// accrued reward through `accounts`, restores validator stake, removes
    /// the selected V2 queue id, and emits its id-bearing cancellation log.
    /// Snapshot, account-read, and checked-arithmetic failures are hard errors.
    pub(super) fn apply_dpos_cancel_undelegate_v2(
        &self,
        snapshot: &mut DposSnapshot,
        accounts: &mut (impl DposAccountPort + ?Sized),
        delegator: [u8; 20],
        validator: [u8; 20],
        id: u64,
    ) -> Result<DposApplyOutcome, anyhow::Error> {
        let Some(entry) = find_undelegation_v2(snapshot, delegator, validator, id).cloned() else {
            return Ok(DposApplyOutcome::mutation_contract_failure(
                DposContractError::NonExistentUndelegation,
            ));
        };
        if !snapshot.total_stakes.contains_key(&validator) {
            return Ok(DposApplyOutcome::mutation_contract_failure(
                DposContractError::NonExistentValidator,
            ));
        }
        let amount = entry.amount.as_u256();
        let loaded_count = checked_dpos_undelegations_count_for_validator(snapshot, validator)?;
        let mut logs = if snapshot
            .delegations
            .get(&validator)
            .and_then(|delegations| delegations.get(&delegator))
            .is_some()
        {
            self.apply_dpos_delegator_reward_claim(snapshot, accounts, validator, delegator)?
        } else {
            let reward_cursor = self.checkpoint_validator_reward_per_stake(snapshot, validator)?;
            add_delegator_validator(&mut snapshot.delegator_validators, delegator, validator);
            snapshot
                .delegation_reward_cursors
                .entry(validator)
                .or_default()
                .insert(
                    delegator,
                    StoredDposRewardIndex::canonical_after_mutation(reward_cursor),
                );
            self.synchronize_reward_reference_graph_cursor(snapshot, validator, delegator)?;
            Vec::new()
        };
        let current_delegation = snapshot
            .delegations
            .entry(validator)
            .or_default()
            .get(&delegator)
            .map(StoredDposTokenAmount::as_u256)
            .unwrap_or_default();
        snapshot.delegations.entry(validator).or_default().insert(
            delegator,
            StoredDposTokenAmount::canonical_u256_after_mutation(
                current_delegation
                    .checked_add(amount)
                    .ok_or_else(|| anyhow::anyhow!("DPoS undelegation V2 cancel overflow"))?,
            ),
        );
        let current_stake = snapshot
            .total_stakes
            .get(&validator)
            .map(StoredDposTokenAmount::as_u256)
            .unwrap_or_default();
        self.set_validator_stake(
            snapshot,
            validator,
            current_stake
                .checked_add(amount)
                .ok_or_else(|| anyhow::anyhow!("DPoS undelegation V2 cancel stake overflow"))?,
        )?;
        remove_undelegation_v2(snapshot, delegator, validator, id);
        self.record_current_validator_metadata_write(
            snapshot,
            validator,
            loaded_count.saturating_sub(1),
        )?;
        logs.push(dpos_undelegate_canceled_v2_log(
            delegator, validator, id, amount,
        )?);
        Ok(DposApplyOutcome::success(logs))
    }
}
