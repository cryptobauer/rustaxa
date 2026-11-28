//! Credits delegated principal and updates the validator stake and vote count.

use super::*;

impl FinalChain {
    pub(super) fn apply_dpos_delegate(
        &self,
        snapshot: &mut DposSnapshot,
        accounts: &mut (impl DposAccountPort + ?Sized),
        delegator: [u8; 20],
        validator: [u8; 20],
        amount: Vec<u8>,
    ) -> Result<DposApplyOutcome, anyhow::Error> {
        let Some(stake) = snapshot.total_stakes.get(&validator) else {
            return Ok(DposApplyOutcome::mutation_contract_failure(
                DposContractError::NonExistentValidator,
            ));
        };
        let current_stake = stake.as_u256();
        let amount = BigUint::from_bytes_be(&amount);
        if amount.bits() > 256 {
            return Ok(DposApplyOutcome::mutation_contract_failure(
                DposContractError::ValidatorsMaxStakeExceeded,
            ));
        }
        let add_amount = u256_from_big_endian(&amount.to_bytes_be());
        let maximum_stake = self.dpos_validator_maximum_stake.as_u256();
        let Some(new_stake) = current_stake.checked_add(add_amount) else {
            return Ok(DposApplyOutcome::mutation_contract_failure(
                DposContractError::ValidatorsMaxStakeExceeded,
            ));
        };
        if new_stake > maximum_stake {
            return Ok(DposApplyOutcome::mutation_contract_failure(
                DposContractError::ValidatorsMaxStakeExceeded,
            ));
        }
        let current_delegation = snapshot
            .delegations
            .get(&validator)
            .and_then(|delegations| delegations.get(&delegator))
            .map(StoredDposTokenAmount::as_u256)
            .unwrap_or_default();
        if current_delegation.is_zero() && add_amount < self.dpos_minimum_deposit.as_u256() {
            return Ok(DposApplyOutcome::mutation_contract_failure(
                DposContractError::InsufficientDelegation,
            ));
        }
        let mut logs = if current_delegation.is_zero() {
            Vec::new()
        } else {
            self.apply_dpos_delegator_reward_claim(snapshot, accounts, validator, delegator)?
        };
        let reward_cursor = if current_delegation.is_zero() {
            self.checkpoint_validator_reward_per_stake(snapshot, validator)?
        } else {
            DposRewardIndex::zero()
        };
        if current_delegation.is_zero() {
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
        }
        snapshot.delegations.entry(validator).or_default().insert(
            delegator,
            StoredDposTokenAmount::canonical_u256_after_mutation(
                current_delegation
                    .checked_add(add_amount)
                    .ok_or_else(|| anyhow::anyhow!("DPoS delegation addition overflow"))?,
            ),
        );
        self.set_validator_stake(snapshot, validator, new_stake)?;
        let persisted_count = checked_dpos_undelegations_count_for_validator(snapshot, validator)?;
        self.record_current_validator_metadata_write(snapshot, validator, persisted_count)?;
        logs.push(dpos_delegated_log(delegator, validator, add_amount)?);
        Ok(DposApplyOutcome::success(logs))
    }

    pub(super) fn set_validator_stake(
        &self,
        snapshot: &mut DposSnapshot,
        validator: [u8; 20],
        new_stake: U256,
    ) -> Result<(), anyhow::Error> {
        let new_stake_bytes = u256_to_big_endian(new_stake);
        let previous_vote_count = *snapshot.vote_counts.get(&validator).unwrap_or(&0);
        let new_vote_count = dpos_vote_count(
            &new_stake_bytes,
            self.dpos_eligibility_balance_threshold,
            self.dpos_vote_eligibility_balance_step,
            self.dpos_validator_maximum_stake,
        )?;
        snapshot.total_vote_count = if previous_vote_count > new_vote_count {
            snapshot
                .total_vote_count
                .checked_sub(previous_vote_count - new_vote_count)
                .ok_or_else(|| anyhow::anyhow!("DPoS total vote count underflow"))?
        } else {
            snapshot
                .total_vote_count
                .checked_add(new_vote_count - previous_vote_count)
                .ok_or_else(|| anyhow::anyhow!("DPoS total vote count overflow"))?
        };
        snapshot.total_stakes.insert(
            validator,
            StoredDposTokenAmount::canonical_u256_after_mutation(new_stake),
        );
        snapshot.vote_counts.insert(validator, new_vote_count);
        Ok(())
    }

    /// Captures Go's earlier-loaded current node after undelegation preflight.
    /// Only full removal of a cursor at the current block needs restoration.
    /// Partial removal and older cursors keep the shared removal behavior.
    /// Missing graph authority is a hard error; this helper does not mutate it.
    pub(super) fn loaded_full_undelegation_node(
        snapshot: &DposSnapshot,
        delegator: [u8; 20],
        validator: [u8; 20],
        amount: U256,
    ) -> Result<Option<(NodeKey, Node)>, anyhow::Error> {
        if snapshot
            .delegations
            .get(&validator)
            .and_then(|rows| rows.get(&delegator))
            .is_none_or(|stake| stake.as_u256() != amount)
        {
            return Ok(None);
        }
        let graph = &snapshot.reward_reference_graph;
        let block = graph.current_block()?;
        if graph.read_cursor(&validator, &delegator)? != block {
            return Ok(None);
        }
        let key = NodeKey { validator, block };
        Ok(Some((key, graph.load_node(&key)?)))
    }

    /// Applies one legacy V1 undelegation to the supplied semantic and account views.
    ///
    /// Business-invalid validator, delegation, amount, and duplicate-queue
    /// states return status-zero outcomes without effects. Successful execution
    /// claims accrued rewards through `accounts`, removes principal, creates the
    /// single V1 queue entry at the selected locking-period boundary, and emits
    /// the legacy logs. State/account invariants and arithmetic failures are
    /// returned as hard errors.
    pub(super) fn apply_dpos_undelegate(
        &self,
        snapshot: &mut DposSnapshot,
        accounts: &mut (impl DposAccountPort + ?Sized),
        delegator: [u8; 20],
        validator: [u8; 20],
        amount: Vec<u8>,
        block_number: FinalChainBlockNumber,
    ) -> Result<DposApplyOutcome, anyhow::Error> {
        let remove_amount = u256_from_big_endian(&amount);
        if find_undelegation(snapshot, delegator, validator).is_some() {
            return Ok(DposApplyOutcome::mutation_contract_failure(
                DposContractError::ExistentUndelegation,
            ));
        }
        if let Some(contract_error) = self.dpos_delegation_removal_v1_contract_preflight(
            snapshot,
            delegator,
            validator,
            remove_amount,
        )? {
            return Ok(DposApplyOutcome::mutation_contract_failure(contract_error));
        }
        let unlock_block = block_number
            .as_u64()
            .checked_add(self.dpos_delegation_locking_period(block_number))
            .ok_or_else(|| anyhow::anyhow!("DPoS undelegation unlock block overflow"))?;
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
        create_undelegation(
            snapshot,
            delegator,
            validator,
            StoredDposTokenAmount::canonical_u256_after_mutation(remove_amount),
            unlock_block,
        )?;
        if snapshot.total_stakes.contains_key(&validator) {
            record_validator_metadata_write(
                snapshot,
                validator,
                self.magnolia_active(block_number),
                loaded_count.wrapping_add(1),
            )?;
        }
        logs.push(dpos_undelegated_log(delegator, validator, remove_amount)?);
        Ok(DposApplyOutcome::success(logs))
    }

    pub(super) fn remove_dpos_delegation_stake(
        &self,
        snapshot: &mut DposSnapshot,
        accounts: &mut (impl DposAccountPort + ?Sized),
        delegator: [u8; 20],
        validator: [u8; 20],
        remove_amount: U256,
        regression_policy: RewardIndexRegressionPolicy,
    ) -> Result<Vec<ReceiptLog>, anyhow::Error> {
        let Some(stake) = snapshot.total_stakes.get(&validator) else {
            anyhow::bail!("Rust FinalChain::finalize DPoS validator does not exist for undelegate")
        };
        let current_stake = stake.as_u256();
        let current_delegation = snapshot
            .delegations
            .get(&validator)
            .ok_or_else(|| {
                anyhow::anyhow!("Rust FinalChain::finalize DPoS delegation does not exist")
            })?
            .get(&delegator)
            .map(StoredDposTokenAmount::as_u256)
            .ok_or_else(|| {
                anyhow::anyhow!("Rust FinalChain::finalize DPoS delegator stake does not exist")
            })?;
        if current_delegation < remove_amount {
            anyhow::bail!(
                "Rust FinalChain::finalize DPoS delegator stake underflows on undelegate"
            );
        }
        if current_stake < remove_amount {
            anyhow::bail!("Rust FinalChain::finalize DPoS stake underflows on undelegate");
        }
        let new_delegation = current_delegation - remove_amount;
        if !new_delegation.is_zero() && new_delegation < self.dpos_minimum_deposit.as_u256() {
            anyhow::bail!("Rust FinalChain::finalize DPoS remaining delegation is below minimum");
        }
        let logs = self.apply_dpos_delegator_reward_claim_with_cursor(
            snapshot,
            accounts,
            validator,
            delegator,
            false,
            regression_policy,
        )?;
        let delegations = snapshot.delegations.get_mut(&validator).ok_or_else(|| {
            anyhow::anyhow!("Rust FinalChain::finalize DPoS delegation does not exist")
        })?;
        if new_delegation.is_zero() {
            delegations.remove(&delegator);
            remove_delegator_validator(&mut snapshot.delegator_validators, delegator, validator);
            if let Some(cursors) = snapshot.delegation_reward_cursors.get_mut(&validator) {
                cursors.remove(&delegator);
            }
            self.remove_reward_reference_graph_cursor(snapshot, validator, delegator)?;
        } else {
            delegations.insert(
                delegator,
                StoredDposTokenAmount::canonical_u256_after_mutation(new_delegation),
            );
            let cursor_block = snapshot.reward_reference_graph.current_block()?;
            snapshot.reward_reference_graph.load_node(&NodeKey {
                validator,
                block: cursor_block,
            })?;
            snapshot
                .reward_reference_graph
                .write_cursor(validator, delegator, cursor_block)?;
            let cursor = snapshot
                .reward_reference_graph
                .load_node(&NodeKey {
                    validator,
                    block: cursor_block,
                })?
                .reward_per_stake;
            snapshot
                .delegation_reward_cursors
                .entry(validator)
                .or_default()
                .insert(
                    delegator,
                    StoredDposRewardIndex::canonical_after_mutation(cursor.clone()),
                );
        }
        let new_stake = current_stake - remove_amount;
        self.set_validator_stake(snapshot, validator, new_stake)?;
        Ok(logs)
    }

    /// Adds redelegated principal to the destination without applying the
    /// standalone `delegate` minimum-deposit rule or emitting `Delegated`.
    ///
    /// Legacy redelegation permits a new destination pair below the minimum,
    /// including a zero-stake pair before Aspen part two. Existing destination
    /// rewards are claimed through `accounts` before its stake changes. The
    /// account port owns reads and reward balance mutations. The legacy map
    /// uses this kernel; the port also permits future staged native adapters
    /// to reuse it without a separate business implementation.
    /// Missing validators and arithmetic or reward-graph errors are hard
    /// errors. Callers must discard their staged state and account effects on
    /// error; this helper does not roll back its inputs.
    pub(super) fn apply_dpos_redelegate_destination(
        &self,
        snapshot: &mut DposSnapshot,
        accounts: &mut (impl DposAccountPort + ?Sized),
        delegator: [u8; 20],
        validator: [u8; 20],
        amount: U256,
    ) -> Result<Vec<ReceiptLog>, anyhow::Error> {
        let current_stake = snapshot
            .total_stakes
            .get(&validator)
            .map(StoredDposTokenAmount::as_u256)
            .ok_or_else(|| {
                anyhow::anyhow!("DPoS redelegation destination validator disappeared")
            })?;
        let existing_delegation = snapshot
            .delegations
            .get(&validator)
            .and_then(|delegations| delegations.get(&delegator))
            .map(StoredDposTokenAmount::as_u256);
        let logs = if existing_delegation.is_some() {
            self.apply_dpos_delegator_reward_claim(snapshot, accounts, validator, delegator)?
        } else {
            let cursor = self.checkpoint_validator_reward_per_stake(snapshot, validator)?;
            add_delegator_validator(&mut snapshot.delegator_validators, delegator, validator);
            snapshot
                .delegation_reward_cursors
                .entry(validator)
                .or_default()
                .insert(
                    delegator,
                    StoredDposRewardIndex::canonical_after_mutation(cursor.clone()),
                );
            self.synchronize_reward_reference_graph_cursor(snapshot, validator, delegator)?;
            Vec::new()
        };
        let next_delegation = existing_delegation
            .unwrap_or_default()
            .checked_add(amount)
            .ok_or_else(|| anyhow::anyhow!("DPoS redelegation destination delegation overflow"))?;
        snapshot.delegations.entry(validator).or_default().insert(
            delegator,
            StoredDposTokenAmount::canonical_u256_after_mutation(next_delegation),
        );
        self.set_validator_stake(
            snapshot,
            validator,
            current_stake
                .checked_add(amount)
                .ok_or_else(|| anyhow::anyhow!("DPoS redelegation destination stake overflow"))?,
        )?;
        let persisted_count = checked_dpos_undelegations_count_for_validator(snapshot, validator)?;
        self.record_current_validator_metadata_write(snapshot, validator, persisted_count)?;
        Ok(logs)
    }
}
