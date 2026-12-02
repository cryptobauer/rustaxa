//! Applies DPoS reward deltas and maintains per-stake reference cursors.

use super::*;

impl FinalChain {
    /// Returns the graph-authoritative cumulative reward-per-stake value.
    /// Node values and intermediates remain arbitrary width.
    pub(super) fn current_validator_reward_per_stake_exact(
        &self,
        snapshot: &DposSnapshot,
        validator: [u8; 20],
    ) -> Result<DposRewardIndex, anyhow::Error> {
        let graph = &snapshot.reward_reference_graph;
        let head_block = graph.read_validator_head(&validator)?;
        let head = graph
            .load_node(&NodeKey {
                validator,
                block: head_block,
            })?
            .reward_per_stake;
        let pool = snapshot
            .delegator_rewards
            .get(&validator)
            .map(StoredDposTokenAmount::amount)
            .unwrap_or_default();
        let total_stake = snapshot
            .total_stakes
            .get(&validator)
            .map(StoredDposTokenAmount::amount)
            .unwrap_or_default();
        if pool.is_zero() || total_stake.is_zero() {
            return Ok(head);
        }
        graph
            .reward_per_stake(&head, pool, self.dpos_validator_maximum_stake, total_stake)
            .map_err(Into::into)
    }

    pub(super) fn apply_reward_reference_graph<T, F>(
        &self,
        snapshot: &mut DposSnapshot,
        operation: F,
    ) -> Result<T, anyhow::Error>
    where
        F: FnOnce(&mut DposRewardGraph) -> Result<T, DposRewardGraphError>,
    {
        operation(&mut snapshot.reward_reference_graph).map_err(Into::into)
    }

    pub(super) fn advance_reward_reference_graph_block(
        &self,
        snapshot: &mut DposSnapshot,
        block_number: FinalChainBlockNumber,
    ) -> Result<(), anyhow::Error> {
        self.apply_reward_reference_graph(snapshot, |graph| {
            graph.next_block(block_number.as_u64())
        })?;
        Ok(())
    }

    pub(super) fn synchronize_reward_reference_graph_cursor(
        &self,
        snapshot: &mut DposSnapshot,
        validator: [u8; 20],
        delegator: [u8; 20],
    ) -> Result<(), anyhow::Error> {
        self.apply_reward_reference_graph(snapshot, |graph| {
            let current_block = graph.current_block()?;
            graph.load_node(&NodeKey {
                validator,
                block: current_block,
            })?;
            graph.write_or_create_cursor(validator, delegator, current_block)
        })?;
        Ok(())
    }

    pub(super) fn remove_reward_reference_graph_cursor(
        &self,
        snapshot: &mut DposSnapshot,
        validator: [u8; 20],
        delegator: [u8; 20],
    ) -> Result<(), anyhow::Error> {
        self.apply_reward_reference_graph(snapshot, |graph| {
            graph.delete_cursor(&validator, &delegator)?;
            Ok(())
        })?;
        Ok(())
    }

    pub(super) fn checkpoint_validator_reward_per_stake(
        &self,
        snapshot: &mut DposSnapshot,
        validator: [u8; 20],
    ) -> Result<DposRewardIndex, anyhow::Error> {
        let rewards_pool = snapshot
            .delegator_rewards
            .get(&validator)
            .map(StoredDposTokenAmount::amount)
            .unwrap_or_default();
        let total_stake = snapshot
            .total_stakes
            .get(&validator)
            .map(StoredDposTokenAmount::amount)
            .unwrap_or_default();
        let (reward_per_stake, created) = self.apply_reward_reference_graph(snapshot, |graph| {
            let current_block = graph.current_block()?;
            match graph.load_node(&NodeKey {
                validator,
                block: current_block,
            }) {
                Ok(node) => return Ok((node.reward_per_stake, false)),
                Err(DposRewardGraphError::MissingNode { .. }) => {}
                Err(error) => return Err(error),
            }
            let head_block = graph.read_validator_head(&validator)?;
            let head = graph
                .load_node(&NodeKey {
                    validator,
                    block: head_block,
                })?
                .reward_per_stake;
            let reward_per_stake = if rewards_pool.is_zero() || total_stake.is_zero() {
                head
            } else {
                graph.reward_per_stake(
                    &head,
                    rewards_pool,
                    self.dpos_validator_maximum_stake,
                    total_stake,
                )?
            };
            graph.bootstrap_node(
                NodeKey {
                    validator,
                    block: current_block,
                },
                Node {
                    reward_per_stake: reward_per_stake.clone(),
                    count: 1,
                },
                true,
                &[],
            )?;
            Ok((reward_per_stake, true))
        })?;
        snapshot.validator_reward_per_stake.insert(
            validator,
            StoredDposRewardIndex::canonical_after_mutation(reward_per_stake.clone()),
        );
        if created {
            snapshot
                .delegator_rewards
                .insert(validator, StoredDposTokenAmount::default());
        }
        Ok(reward_per_stake)
    }

    /// Applies validated DPoS reward deltas to a staged snapshot.
    ///
    /// The caller must pass a clone that has not been persisted or published.
    /// The method updates commission rewards, delegator reward pools, and the
    /// Aspen reward-supply counters using checked arithmetic.
    pub(super) fn apply_dpos_reward_deltas(
        &self,
        snapshot: &mut DposSnapshot,
        rewards: DposRewardDeltas,
        supply_after: AspenSupplyState,
    ) -> Result<(), anyhow::Error> {
        for validator in &rewards.reward_row_writes {
            anyhow::ensure!(
                snapshot.total_stakes.contains_key(validator)
                    && snapshot.validator_metadata.contains_key(validator),
                "FINAL_CHAIN_DPOS_REWARD_ROW_WRITE_REQUIRES_LIVE_VALIDATOR"
            );
        }
        apply_reward_map(
            &mut snapshot.commission_rewards,
            rewards.commission_rewards,
            "validator commission reward overflow",
        )?;
        apply_reward_map(
            &mut snapshot.delegator_rewards,
            rewards.delegator_rewards,
            "validator delegator reward overflow",
        )?;
        for validator in rewards.reward_row_writes {
            for pools in [
                &mut snapshot.commission_rewards,
                &mut snapshot.delegator_rewards,
            ] {
                let amount = pools
                    .get(&validator)
                    .map(StoredDposTokenAmount::amount)
                    .unwrap_or_default();
                pools.insert(
                    validator,
                    StoredDposTokenAmount::canonical_after_mutation(amount),
                );
            }
        }
        snapshot.aspen_supply_state = supply_after;
        Ok(())
    }
}
