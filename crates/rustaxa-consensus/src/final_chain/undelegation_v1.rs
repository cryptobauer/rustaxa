//! Moves stake through the V1 undelegation custody and confirmation path.

use super::*;

impl FinalChain {
    /// Confirms one mature legacy V1 undelegation against exact account state.
    ///
    /// Missing and locked entries are status-zero contract failures. A success
    /// removes the queue entry, applies the Magnolia validator cleanup rule,
    /// transfers custody from the DPoS contract to the delegator through the
    /// supplied account port, and emits the confirmation log. Insufficient
    /// custody, account arithmetic, and snapshot inconsistencies are hard
    /// errors and expose no successful semantic outcome.
    pub(super) fn apply_dpos_confirm_undelegate(
        &self,
        snapshot: &mut DposSnapshot,
        accounts: &mut (impl DposAccountPort + ?Sized),
        delegator: [u8; 20],
        validator: [u8; 20],
        block_number: FinalChainBlockNumber,
    ) -> Result<DposApplyOutcome, anyhow::Error> {
        let Some(entry) = find_undelegation(snapshot, delegator, validator).cloned() else {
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
            anyhow::bail!("DPoS contract balance insufficient for undelegation confirmation");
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
        remove_undelegation(snapshot, delegator, validator).ok_or_else(|| {
            anyhow::anyhow!("DPoS V1 undelegation disappeared after successful preflight")
        })?;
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
        // Load the recipient before the port-specific addition so authoritative
        // staged read failures retain their typed error. Once loaded, only the
        // bounded legacy map can fail addition, and that failure preserves the
        // historical V1 overflow diagnostic below.
        accounts.account(delegator)?;
        accounts.subtract_balance(DPOS_CONTRACT_ADDRESS, &amount_exact)?;
        accounts
            .add_balance(delegator, &amount_exact)
            .map_err(|_| anyhow::anyhow!("DPoS undelegation confirmation balance overflow"))?;
        Ok(DposApplyOutcome::success(vec![
            dpos_undelegate_confirmed_log(delegator, validator, amount)?,
        ]))
    }

    /// Cancels one legacy V1 undelegation into the supplied account view.
    ///
    /// Missing queue and validator states are ordered status-zero contract
    /// failures. Success removes the single V1 custody entry, restores or
    /// creates the delegation, claims any accrued reward through `accounts`,
    /// restores validator stake, and emits the legacy cancellation log.
    /// Snapshot, account-read, and checked-arithmetic failures are hard errors.
    pub(super) fn apply_dpos_cancel_undelegate(
        &self,
        snapshot: &mut DposSnapshot,
        accounts: &mut (impl DposAccountPort + ?Sized),
        delegator: [u8; 20],
        validator: [u8; 20],
    ) -> Result<DposApplyOutcome, anyhow::Error> {
        let Some(entry) = find_undelegation(snapshot, delegator, validator).cloned() else {
            return Ok(DposApplyOutcome::mutation_contract_failure(
                DposContractError::NonExistentUndelegation,
            ));
        };
        if !snapshot.total_stakes.contains_key(&validator) {
            return Ok(DposApplyOutcome::mutation_contract_failure(
                DposContractError::NonExistentValidator,
            ));
        }
        let loaded_count = checked_dpos_undelegations_count_for_validator(snapshot, validator)?;
        remove_undelegation(snapshot, delegator, validator).ok_or_else(|| {
            anyhow::anyhow!("DPoS V1 undelegation disappeared after successful preflight")
        })?;
        let amount = entry.amount.as_u256();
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
                    StoredDposRewardIndex::canonical_after_mutation(reward_cursor.clone()),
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
                    .ok_or_else(|| anyhow::anyhow!("DPoS undelegation V1 cancel overflow"))?,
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
                .ok_or_else(|| anyhow::anyhow!("DPoS undelegation V1 cancel stake overflow"))?,
        )?;
        self.record_current_validator_metadata_write(
            snapshot,
            validator,
            loaded_count.saturating_sub(1),
        )?;
        logs.push(dpos_undelegate_canceled_log(delegator, validator, amount)?);
        Ok(DposApplyOutcome::success(logs))
    }
}
