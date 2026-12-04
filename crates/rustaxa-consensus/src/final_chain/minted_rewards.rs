//! Plans minted validator rewards and Aspen supply and yield changes.

use super::*;

impl FinalChain {
    /// Plans minted DPoS rewards for decoded distribution stats.
    ///
    /// Before Aspen part two this uses the fixed annual yield formula. At and
    /// after Aspen part two, it performs the Go-compatible lazy supply
    /// migration, calculates the dynamic yield curve with integer arithmetic,
    /// and advances the transient supply after each decoded rewards period.
    pub(super) fn plan_minted_rewards(
        &self,
        current_block_number: FinalChainBlockNumber,
        distribution_stats: &[RewardsBlockDistribution],
        snapshot: &DposSnapshot,
    ) -> Result<MintedRewardPlan, anyhow::Error> {
        let mut plan = MintedRewardPlan {
            dpos_rewards: DposRewardDeltas::default(),
            total_minted_reward: DposTokenAmount::zero(),
            supply_after: snapshot.aspen_supply_state.clone(),
        };
        // StateAPI's protocol gate disables both fixed and Aspen dynamic
        // rewards when the configured legacy yield percentage is zero.
        if self.rewards_config.yield_percentage == 0 {
            return Ok(plan);
        }
        let mut dynamic_total_supply = snapshot
            .aspen_supply_state
            .total_supply()
            .map(StoredDposTokenAmount::amount);

        for stats in distribution_stats {
            // Go visits existing stats validators even when the minted amount
            // rounds to zero. The disabled-yield return above does not touch rows.
            for validator in stats.validators_stats.keys() {
                if snapshot.total_stakes.contains_key(validator)
                    && snapshot.validator_metadata.contains_key(validator)
                {
                    plan.dpos_rewards.reward_row_writes.insert(*validator);
                }
            }
            let reward_context = self.minted_block_reward(
                current_block_number,
                stats,
                snapshot,
                dynamic_total_supply,
            )?;
            let block_reward = reward_context.block_reward.as_u256();
            if block_reward.is_zero() {
                if let Some(total_supply) = reward_context.total_supply_before {
                    dynamic_total_supply = Some(total_supply);
                    plan.supply_after = AspenSupplyState::Migrated {
                        total_supply: StoredDposTokenAmount::canonical_after_mutation(total_supply),
                        current_yield: reward_context.current_yield,
                    };
                }
                continue;
            }

            let mut dag_proposers_reward = block_reward;
            let mut votes_reward = U256::zero();
            let mut block_author_reward = U256::zero();
            if stats.total_votes_weight > 0 {
                dag_proposers_reward = percent_of(
                    block_reward,
                    self.rewards_config.dag_proposers_reward_percent,
                    "DAG proposer reward",
                )?;
                votes_reward = block_reward
                    .checked_sub(dag_proposers_reward)
                    .ok_or_else(|| anyhow::anyhow!("vote reward subtraction underflow"))?;
                let bonus_reward = percent_of(
                    block_reward,
                    self.rewards_config.max_block_author_reward_percent,
                    "block author reward",
                )?;
                votes_reward = votes_reward
                    .checked_sub(bonus_reward)
                    .ok_or_else(|| anyhow::anyhow!("block author reward exceeds vote reward"))?;
                let max_votes_weight = stats.max_votes_weight.max(stats.total_votes_weight);
                block_author_reward = if max_votes_weight == stats.total_votes_weight {
                    bonus_reward
                } else {
                    let two_t_plus_one = max_votes_weight
                        .checked_mul(2)
                        .and_then(|value| value.checked_div(3))
                        .and_then(|value| value.checked_add(1))
                        .ok_or_else(|| anyhow::anyhow!("reward max vote weight overflow"))?;
                    let denominator =
                        max_votes_weight
                            .checked_sub(two_t_plus_one)
                            .ok_or_else(|| {
                                anyhow::anyhow!("reward max vote weight denominator underflow")
                            })?;
                    if denominator == 0 {
                        U256::zero()
                    } else {
                        let bonus_votes_weight =
                            stats.total_votes_weight.saturating_sub(two_t_plus_one);
                        bonus_reward
                            .checked_mul(U256::from(bonus_votes_weight))
                            .ok_or_else(|| {
                                anyhow::anyhow!("block author reward multiplication overflow")
                            })?
                            / U256::from(denominator)
                    }
                };
            }

            let minted_before_stats = plan.total_minted_reward;
            if !block_author_reward.is_zero() {
                self.add_minted_validator_reward(
                    snapshot,
                    &mut plan,
                    stats.block_author.0,
                    DposTokenAmount::from(block_author_reward),
                )?;
            }

            for (validator, validator_stats) in &stats.validators_stats {
                let mut validator_reward = U256::zero();
                if validator_stats.dag_blocks_count > 0 {
                    anyhow::ensure!(
                        stats.total_dag_blocks_count > 0,
                        "reward DAG block count is zero while validator DAG count is nonzero"
                    );
                    let dag_reward = dag_proposers_reward
                        .checked_mul(U256::from(validator_stats.dag_blocks_count))
                        .ok_or_else(|| anyhow::anyhow!("DAG reward multiplication overflow"))?
                        / U256::from(stats.total_dag_blocks_count);
                    validator_reward = validator_reward
                        .checked_add(dag_reward)
                        .ok_or_else(|| anyhow::anyhow!("validator DAG reward overflow"))?;
                }
                if validator_stats.vote_weight > 0 {
                    anyhow::ensure!(
                        stats.total_votes_weight > 0,
                        "reward total vote weight is zero while validator vote weight is nonzero"
                    );
                    let vote_reward = votes_reward
                        .checked_mul(U256::from(validator_stats.vote_weight))
                        .ok_or_else(|| anyhow::anyhow!("vote reward multiplication overflow"))?
                        / U256::from(stats.total_votes_weight);
                    validator_reward = validator_reward
                        .checked_add(vote_reward)
                        .ok_or_else(|| anyhow::anyhow!("validator vote reward overflow"))?;
                }
                if !validator_reward.is_zero() {
                    self.add_minted_validator_reward(
                        snapshot,
                        &mut plan,
                        *validator,
                        DposTokenAmount::from(validator_reward),
                    )?;
                }
            }
            if let Some(total_supply_before) = reward_context.total_supply_before {
                let minted_for_stats = plan
                    .total_minted_reward
                    .checked_sub(minted_before_stats)
                    .ok_or_else(|| anyhow::anyhow!("stats minted reward subtraction underflow"))?;
                let total_supply_after = total_supply_before
                    .checked_add(minted_for_stats)
                    .ok_or_else(|| anyhow::anyhow!("Aspen total supply overflow"))?;
                anyhow::ensure!(
                    total_supply_after.as_u256() <= self.rewards_config.aspen_max_supply.as_u256(),
                    "Aspen total supply exceeds maximum supply"
                );
                dynamic_total_supply = Some(total_supply_after);
                plan.supply_after = AspenSupplyState::Migrated {
                    total_supply: StoredDposTokenAmount::canonical_after_mutation(
                        total_supply_after,
                    ),
                    current_yield: reward_context.current_yield,
                };
            }
        }

        if !self.aspen_part_two_active(current_block_number)
            && current_block_number >= self.rewards_config.aspen_part_one_period
            && !plan.total_minted_reward.is_zero()
        {
            let current = plan
                .supply_after
                .minted_tokens()
                .map(StoredDposTokenAmount::amount)
                .ok_or_else(|| {
                    anyhow::anyhow!("Aspen minted-token counter state is not available")
                })?;
            plan.supply_after = AspenSupplyState::Unmigrated {
                minted_tokens: StoredDposTokenAmount::canonical_after_mutation(
                    current
                        .checked_add(plan.total_minted_reward)
                        .ok_or_else(|| anyhow::anyhow!("Aspen minted-token counter overflow"))?,
                ),
            };
        }

        Ok(plan)
    }

    pub(super) fn minted_block_reward(
        &self,
        current_block_number: FinalChainBlockNumber,
        stats: &RewardsBlockDistribution,
        snapshot: &DposSnapshot,
        dynamic_total_supply: Option<DposTokenAmount>,
    ) -> Result<BlockRewardContext, anyhow::Error> {
        if self.aspen_part_two_active(current_block_number) {
            let total_supply_before = match dynamic_total_supply {
                Some(total_supply) => total_supply,
                None => Self::initial_aspen_part_two_supply(&self.rewards_config, snapshot)?,
            };
            let current_yield = self.aspen_current_yield(total_supply_before)?;
            let block_reward = self.aspen_dynamic_block_reward(
                current_block_number,
                stats,
                total_staked_amount(snapshot)?,
                current_yield,
            )?;
            return Ok(BlockRewardContext {
                block_reward,
                total_supply_before: Some(total_supply_before),
                current_yield,
            });
        }

        Ok(BlockRewardContext {
            block_reward: self.fixed_yield_block_reward(snapshot)?,
            total_supply_before: None,
            current_yield: AspenYield::default(),
        })
    }

    pub(super) fn fixed_yield_block_reward(
        &self,
        snapshot: &DposSnapshot,
    ) -> Result<DposTokenAmount, anyhow::Error> {
        self.fixed_yield_reward_on(total_staked_amount(snapshot)?)
    }

    pub(super) fn fixed_yield_reward_on(&self, amount_delegated: U256) -> Result<DposTokenAmount> {
        if amount_delegated.is_zero() || self.rewards_config.yield_percentage == 0 {
            return Ok(DposTokenAmount::zero());
        }
        anyhow::ensure!(
            self.rewards_config.dpos_blocks_per_year != 0,
            "fixed-yield reward distribution requires nonzero DPoS blocks per year"
        );
        let denominator = U256::from(100u64)
            .checked_mul(U256::from(self.rewards_config.dpos_blocks_per_year))
            .ok_or_else(|| anyhow::anyhow!("fixed-yield reward denominator overflow"))?;
        Ok(DposTokenAmount::from(
            amount_delegated
                .checked_mul(U256::from(self.rewards_config.yield_percentage))
                .ok_or_else(|| anyhow::anyhow!("fixed-yield reward multiplication overflow"))?
                / denominator,
        ))
    }

    pub(super) fn initial_aspen_part_two_supply(
        config: &FinalChainRewardsConfig,
        snapshot: &DposSnapshot,
    ) -> Result<DposTokenAmount, anyhow::Error> {
        let minted_tokens = snapshot
            .aspen_supply_state
            .minted_tokens()
            .map(StoredDposTokenAmount::amount)
            .unwrap_or_default();
        Self::initial_supply_with_minted(config, minted_tokens)
    }

    pub(super) fn initial_supply_with_minted(
        config: &FinalChainRewardsConfig,
        minted_tokens: DposTokenAmount,
    ) -> Result<DposTokenAmount> {
        let genesis_balance_sum = config
            .genesis_balance_sum
            .context("Aspen genesis balance sum is unavailable")?;
        let generated_rewards = config.aspen_generated_rewards;
        let initial_supply = genesis_balance_sum
            .checked_add(generated_rewards)
            .and_then(|total| total.checked_add(minted_tokens))
            .ok_or_else(|| anyhow::anyhow!("Aspen initial total supply overflow"))?;
        anyhow::ensure!(
            initial_supply.as_u256() <= config.aspen_max_supply.as_u256(),
            "Aspen maximum supply is below current total supply"
        );
        Ok(initial_supply)
    }

    /// Go's genesis path persists only the low 64 bits of the uint256 curve.
    /// Its zero divisor yields zero, and multiplication wraps at 256 bits.
    /// No reward is minted at genesis; ordinary reward checks remain separate.
    pub(super) fn aspen_genesis_yield(
        config: &FinalChainRewardsConfig,
        total_supply: DposTokenAmount,
    ) -> AspenYield {
        let supply = total_supply.as_u256();
        let numerator = config
            .aspen_max_supply
            .as_u256()
            .overflowing_sub(supply)
            .0
            .overflowing_mul(U256::from(ASPEN_YIELD_PRECISION))
            .0;
        let value = if supply.is_zero() {
            U256::zero()
        } else {
            numerator / supply
        };
        AspenYield(value.low_u64())
    }

    pub(super) fn aspen_current_yield(
        &self,
        total_supply: DposTokenAmount,
    ) -> Result<AspenYield, anyhow::Error> {
        let total_supply = total_supply.as_u256();
        anyhow::ensure!(
            !total_supply.is_zero(),
            "Aspen dynamic yield requires nonzero total supply"
        );
        let max_supply = self.rewards_config.aspen_max_supply.as_u256();
        anyhow::ensure!(
            max_supply >= total_supply,
            "Aspen maximum supply is below current total supply"
        );
        let yield_value = max_supply
            .checked_sub(total_supply)
            .and_then(|remaining| remaining.checked_mul(U256::from(ASPEN_YIELD_PRECISION)))
            .ok_or_else(|| anyhow::anyhow!("Aspen dynamic yield multiplication overflow"))?
            / total_supply;
        anyhow::ensure!(
            yield_value <= U256::from(u64::MAX),
            "Aspen dynamic yield does not fit into u64"
        );
        Ok(AspenYield(yield_value.as_u64()))
    }

    pub(super) fn aspen_dynamic_block_reward(
        &self,
        current_block_number: FinalChainBlockNumber,
        stats: &RewardsBlockDistribution,
        amount_delegated: U256,
        current_yield: AspenYield,
    ) -> Result<DposTokenAmount, anyhow::Error> {
        if amount_delegated.is_zero() || current_yield.as_u64() == 0 {
            return Ok(DposTokenAmount::zero());
        }
        let blocks_per_year = self.reward_blocks_per_year(current_block_number, stats)?;
        let denominator = U256::from(ASPEN_YIELD_PRECISION)
            .checked_mul(U256::from(blocks_per_year))
            .ok_or_else(|| anyhow::anyhow!("Aspen dynamic reward denominator overflow"))?;
        amount_delegated
            .checked_mul(U256::from(current_yield.as_u64()))
            .ok_or_else(|| anyhow::anyhow!("Aspen dynamic reward multiplication overflow"))
            .map(|reward| DposTokenAmount::from(reward / denominator))
    }

    pub(super) fn reward_blocks_per_year(
        &self,
        current_block_number: FinalChainBlockNumber,
        stats: &RewardsBlockDistribution,
    ) -> Result<u32, anyhow::Error> {
        let blocks_per_year = if current_block_number >= self.rewards_config.cacti_period {
            anyhow::ensure!(
                stats.blocks_per_year != 0,
                "Cacti reward distribution requires runtime blocks per year"
            );
            stats.blocks_per_year
        } else {
            self.rewards_config.dpos_blocks_per_year
        };
        anyhow::ensure!(
            blocks_per_year != 0,
            "reward distribution requires nonzero DPoS blocks per year"
        );
        Ok(blocks_per_year)
    }

    pub(super) fn aspen_part_two_active(&self, block_number: FinalChainBlockNumber) -> bool {
        block_number >= self.rewards_config.aspen_part_two_period
    }

    pub(super) fn add_minted_validator_reward(
        &self,
        snapshot: &DposSnapshot,
        plan: &mut MintedRewardPlan,
        validator: [u8; 20],
        reward: DposTokenAmount,
    ) -> Result<(), anyhow::Error> {
        let Some(metadata) = snapshot.validator_metadata.get(&validator) else {
            return Ok(());
        };
        if snapshot.total_stakes.contains_key(&validator) {
            plan.dpos_rewards.reward_row_writes.insert(validator);
        }
        let reward = reward.as_u256();
        let commission = percent_of_max_commission(reward, metadata.commission)?;
        let delegator_reward = reward
            .checked_sub(commission)
            .ok_or_else(|| anyhow::anyhow!("delegator reward subtraction underflow"))?;
        merge_reward_value(
            &mut plan.dpos_rewards.commission_rewards,
            validator,
            DposTokenAmount::from(commission),
        )?;
        merge_reward_value(
            &mut plan.dpos_rewards.delegator_rewards,
            validator,
            DposTokenAmount::from(delegator_reward),
        )?;
        let reward = DposTokenAmount::from(reward);
        plan.total_minted_reward = plan
            .total_minted_reward
            .checked_add(reward)
            .ok_or_else(|| anyhow::anyhow!("total minted reward overflow"))?;
        Ok(())
    }
}
