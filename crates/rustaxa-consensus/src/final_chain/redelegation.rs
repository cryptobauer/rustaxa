//! Applies redelegation mutations and historical hardfork corrections.

use super::*;

impl FinalChain {
    /// Applies one legacy redelegation against staged account and DPoS state.
    ///
    /// Expected contract failures return a status-zero outcome. Arithmetic,
    /// snapshot corruption, and the still-unmodeled repeated reward-bearing
    /// same-validator history remain hard finalization errors so Rust never
    /// publishes a silently divergent historical reward state.
    /// `accounts` supplies account reads and reward balance effects through
    /// the shared port. Successful outcomes preserve total principal and carry
    /// native logs except for the explicitly modeled pre-fix same-validator
    /// corruption behavior. Hard errors require discarding staged snapshot/account
    /// changes. This kernel does not authenticate physical rows or provide
    /// rollback; those remain responsibilities of the calling boundary.
    /// The original loaded node is additionally restored for the exact bounded
    /// source-current full/new or full/existing profiles selected by the shared
    /// eligibility helpers. Other distinct-validator histories retain their policy.
    #[allow(
        clippy::too_many_arguments,
        reason = "Redelegation needs separate validator identities and the current execution state."
    )]
    pub(super) fn apply_dpos_redelegate(
        &self,
        snapshot: &mut DposSnapshot,
        accounts: &mut (impl DposAccountPort + ?Sized),
        delegator: [u8; 20],
        from: [u8; 20],
        to: [u8; 20],
        amount: Vec<u8>,
        block_number: FinalChainBlockNumber,
    ) -> Result<DposApplyOutcome, anyhow::Error> {
        let amount = u256_from_big_endian(&amount);
        if let Some(contract_error) = self.dpos_redelegate_contract_failure(
            snapshot,
            delegator,
            from,
            to,
            amount,
            block_number,
        )? {
            return Ok(DposApplyOutcome::mutation_contract_failure(contract_error));
        }
        let original_source_shape = checked_validator_row_shape(snapshot, from)?;
        let original_source_count = checked_dpos_undelegations_count_for_validator(snapshot, from)?;
        // Restore the actual earlier-loaded current source copy only within the
        // evidence-bound distinct-validator profile. Other kernel paths retain
        // their behavior, including the separate pre-fix same-validator repair.
        let current_source_loaded_node = if self.aspen_part_two_active(block_number)
            && self.cacti_active(block_number)
            && from != to
            && snapshot.delegation_ledger_history_complete
            && snapshot.redelegate_same_validator_history_complete
            && (snapshot
                .total_stakes
                .get(&from)
                .is_some_and(|stake| stake.as_u256() > amount)
                || snapshot
                    .commission_rewards
                    .get(&from)
                    .is_some_and(|pool| !pool.is_zero()))
            && snapshot
                .delegations
                .get(&from)
                .and_then(|rows| rows.get(&delegator))
                .is_some_and(|principal| principal.as_u256() == amount)
            && snapshot
                .reward_reference_graph
                .read_cursor(&from, &delegator)?
                == snapshot.reward_reference_graph.current_block()?
        {
            let key = NodeKey {
                validator: from,
                block: snapshot.reward_reference_graph.current_block()?,
            };
            Some((key, snapshot.reward_reference_graph.load_node(&key)?))
        } else {
            None
        };
        let bounded_source_loaded_node = current_source_loaded_node.or(self
            .bounded_redelegate_loaded_source_node(
                snapshot,
                delegator,
                from,
                to,
                amount,
                block_number,
            )?);
        let bounded_source_loaded_node = bounded_source_loaded_node.or(self
            .bounded_existing_destination_loaded_source_node(
                snapshot,
                delegator,
                from,
                to,
                amount,
                block_number,
            )?);
        let bounded_source_loaded_node = bounded_source_loaded_node.or(self
            .bounded_both_current_three_loaded_source_node(
                snapshot,
                delegator,
                from,
                to,
                amount,
                block_number,
            )?);
        let bounded_source_loaded_node = bounded_source_loaded_node.or(self
            .bounded_both_current_four_loaded_source_node(
                snapshot,
                delegator,
                from,
                to,
                amount,
                block_number,
            )?);
        let same_validator = from == to;
        let regression_policy = if same_validator
            && block_number == self.rewards_config.fix_redelegate_block_num
            && self.is_pre_fix_same_validator_redelegate_corrupted(snapshot, from)?
        {
            RewardIndexRegressionPolicy::LegacyFixActivationZeroPayout
        } else {
            RewardIndexRegressionPolicy::Reject
        };
        let stale_same_validator_head =
            if same_validator && block_number <= self.rewards_config.fix_redelegate_block_num {
                Some(snapshot.reward_reference_graph.read_validator_head(&from)?)
            } else {
                None
            };
        let repeated_full_loaded_node = if same_validator
            && block_number <= self.rewards_config.fix_redelegate_block_num
            && snapshot
                .delegations
                .get(&from)
                .and_then(|delegations| delegations.get(&delegator))
                .is_some_and(|delegation| delegation.as_u256() == amount)
        {
            let graph = &snapshot.reward_reference_graph;
            let cursor_block = graph.read_cursor(&from, &delegator)?;
            let current_block = graph.current_block()?;
            if cursor_block == current_block {
                let key = NodeKey {
                    validator: from,
                    block: current_block,
                };
                Some((key, graph.load_node(&key)?))
            } else {
                None
            }
        } else {
            None
        };
        if same_validator {
            let rewards_pool = snapshot
                .delegator_rewards
                .get(&from)
                .map(StoredDposTokenAmount::as_u256)
                .unwrap_or_default();
            if !rewards_pool.is_zero()
                && block_number < self.rewards_config.fix_redelegate_block_num
                && self.is_pre_fix_same_validator_redelegate_corrupted(snapshot, from)?
            {
                anyhow::bail!(
                    "Rust FinalChain cannot replay repeated reward-bearing same-validator redelegation before the historical fix"
                );
            }
        }
        let initial_same_stake = same_validator
            .then(|| {
                snapshot
                    .total_stakes
                    .get(&from)
                    .map(StoredDposTokenAmount::as_u256)
            })
            .flatten();
        let initial_same_vote =
            same_validator.then(|| snapshot.vote_counts.get(&from).copied().unwrap_or_default());
        let initial_same_delegator_rewards =
            same_validator.then(|| snapshot.delegator_rewards.get(&from).cloned());
        let omitted_source_checkpoint = !same_validator
            && self.aspen_part_two_active(block_number)
            && self.cacti_active(block_number)
            && snapshot
                .total_stakes
                .get(&from)
                .is_some_and(|stake| stake.as_u256() == amount)
            && snapshot
                .commission_rewards
                .get(&from)
                .is_none_or(StoredDposTokenAmount::is_zero)
            && dpos_undelegations_count_for_validator(snapshot, from) != 0;
        let source_current_was_absent = omitted_source_checkpoint
            && matches!(
                snapshot.reward_reference_graph.load_node(&NodeKey {
                    validator: from,
                    block: snapshot.reward_reference_graph.current_block()?,
                }),
                Err(DposRewardGraphError::MissingNode { .. })
            );
        let source_pool_before = snapshot.delegator_rewards.get(&from).cloned();
        let source_index_before = snapshot.validator_reward_per_stake.get(&from).cloned();
        let mut logs = self
            .remove_dpos_delegation_stake(
                snapshot,
                accounts,
                delegator,
                from,
                amount,
                regression_policy,
            )?
            .into_iter()
            .filter(is_dpos_rewards_claimed_log)
            .collect::<Vec<_>>();
        let total_vote_count_after_source = snapshot.total_vote_count;
        if omitted_source_checkpoint && source_current_was_absent {
            snapshot
                .reward_reference_graph
                .detach_validator_head(&from)?;
            match source_pool_before {
                Some(pool) => {
                    snapshot.delegator_rewards.insert(from, pool);
                }
                None => {
                    snapshot.delegator_rewards.remove(&from);
                }
            }
            match source_index_before {
                Some(index) => {
                    snapshot.validator_reward_per_stake.insert(from, index);
                }
                None => {
                    snapshot.validator_reward_per_stake.remove(&from);
                }
            }
        }
        if !omitted_source_checkpoint
            && let Some((key, loaded)) = repeated_full_loaded_node.or(bounded_source_loaded_node)
        {
            snapshot
                .reward_reference_graph
                .restore_loaded_node(key, loaded)?;
        }
        if !same_validator
            && snapshot
                .total_stakes
                .get(&from)
                .is_some_and(StoredDposTokenAmount::is_zero)
            && snapshot
                .commission_rewards
                .get(&from)
                .is_none_or(StoredDposTokenAmount::is_zero)
            && (!self.magnolia_active(block_number)
                || dpos_undelegations_count_for_validator(snapshot, from) == 0)
        {
            remove_dpos_validator(snapshot, from, true)?;
        }
        if snapshot.total_stakes.contains_key(&from) {
            let retained_without_write = snapshot
                .total_stakes
                .get(&from)
                .is_some_and(StoredDposTokenAmount::is_zero)
                && snapshot
                    .commission_rewards
                    .get(&from)
                    .is_none_or(StoredDposTokenAmount::is_zero)
                && !self.ficus_active_at(block_number);
            if retained_without_write {
                if let Some(shape) = original_source_shape {
                    record_validator_metadata_write(
                        snapshot,
                        from,
                        shape == ValidatorRowShape::Extended,
                        original_source_count,
                    )?;
                }
            } else {
                record_validator_metadata_write(
                    snapshot,
                    from,
                    self.magnolia_active(block_number),
                    original_source_count,
                )?;
            }
        }
        logs.extend(
            self.apply_dpos_redelegate_destination(snapshot, accounts, delegator, to, amount)?
                .into_iter()
                .filter(is_dpos_rewards_claimed_log),
        );

        // Before and at the historical fix block, legacy loaded two stale
        // validator objects for a same-validator redelegation. The destination
        // write therefore persisted `initial_stake + amount`, while eligible
        // vote aggregation retained both the source and destination deltas and
        // the stale destination reward record restored the pre-claim pool.
        if same_validator {
            let initial_stake = initial_same_stake
                .ok_or_else(|| anyhow::anyhow!("DPoS same-validator redelegation lost stake"))?;
            let initial_vote = initial_same_vote.unwrap_or_default();
            let inflated_stake = initial_stake.checked_add(amount).ok_or_else(|| {
                anyhow::anyhow!("DPoS same-validator redelegation stake overflow")
            })?;
            let inflated_vote = dpos_vote_count(
                &u256_to_big_endian(inflated_stake),
                self.dpos_eligibility_balance_threshold,
                self.dpos_vote_eligibility_balance_step,
                self.dpos_validator_maximum_stake,
            )?;
            snapshot.total_vote_count = if initial_vote == inflated_vote {
                total_vote_count_after_source
            } else {
                total_vote_count_after_source
                    .checked_sub(initial_vote)
                    .and_then(|total| total.checked_add(inflated_vote))
                    .ok_or_else(|| {
                        anyhow::anyhow!(
                            "DPoS same-validator legacy destination vote update overflow"
                        )
                    })?
            };
            snapshot.total_stakes.insert(
                from,
                StoredDposTokenAmount::canonical_u256_after_mutation(inflated_stake),
            );
            snapshot.vote_counts.insert(from, inflated_vote);
            match initial_same_delegator_rewards.flatten() {
                Some(rewards) => {
                    snapshot.delegator_rewards.insert(from, rewards);
                }
                None => {
                    snapshot.delegator_rewards.remove(&from);
                }
            }
            snapshot
                .reward_reference_graph
                .overwrite_validator_head_stale(
                    from,
                    stale_same_validator_head.ok_or_else(|| {
                        anyhow::anyhow!("DPoS same-validator stale head was not captured")
                    })?,
                )?;
        }
        logs.push(dpos_redelegated_log(delegator, from, to, amount)?);
        if same_validator && block_number <= self.rewards_config.fix_redelegate_block_num {
            snapshot.redelegate_same_validator_corruption.insert(from);
        }
        Ok(DposApplyOutcome::success(logs))
    }

    pub(super) fn apply_redelegate_hardfork_corrections(
        &self,
        snapshot: &mut DposSnapshot,
        block_number: FinalChainBlockNumber,
    ) -> Result<(), anyhow::Error> {
        if block_number != self.rewards_config.fix_redelegate_block_num {
            return Ok(());
        }
        let mut candidate = snapshot.clone();
        for correction in &self.rewards_config.redelegations {
            let current_stake = candidate
                .total_stakes
                .get(&correction.validator)
                .map(StoredDposTokenAmount::as_u256)
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "Rust FinalChain::finalize DPoS hardfork redelegation validator does not exist"
                    )
                })?;
            candidate
                .delegations
                .get(&correction.validator)
                .and_then(|delegations| delegations.get(&correction.delegator))
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "Rust FinalChain::finalize DPoS hardfork redelegation delegator does not exist"
                    )
                })?;
            let affected_cursor_block = candidate
                .reward_reference_graph
                .read_cursor(&correction.validator, &correction.delegator)?;
            candidate
                .reward_reference_graph
                .rebind_stale_validator_head(
                    correction.validator,
                    correction.delegator,
                    affected_cursor_block,
                )?;
            let new_stake = current_stake
                .checked_sub(correction.amount.as_u256())
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "Rust FinalChain::finalize DPoS hardfork redelegation underflows stake"
                    )
                })?;
            candidate.total_stakes.insert(
                correction.validator,
                StoredDposTokenAmount::canonical_u256_after_mutation(new_stake),
            );
            let corrected_vote_count = dpos_vote_count(
                &u256_to_big_endian(new_stake),
                self.dpos_eligibility_balance_threshold,
                self.dpos_vote_eligibility_balance_step,
                self.dpos_validator_maximum_stake,
            )?;
            candidate
                .vote_counts
                .insert(correction.validator, corrected_vote_count);
        }
        *snapshot = candidate;
        Ok(())
    }
}
