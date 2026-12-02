//! Reconstruct reward distribution and serialize validator reward pools.

use super::*;

impl FinalChainNativeSession<'_> {
    pub(super) fn reconstruct_rewards(
        &self,
        distributions: &[RewardsBlockDistribution],
        snapshot: &mut DposSnapshot,
        trace: &mut FinalChainNativeRawTrace<'_>,
        accounts: &mut StagedDposAccountPort,
        boundaries: &mut Vec<FinalChainNativeRewardsBoundary>,
    ) -> std::result::Result<DposTokenAmount, FinalChainNativeSessionError> {
        let mut total_reward = DposTokenAmount::zero();
        let mut dynamic_total_supply = snapshot
            .aspen_supply_state
            .total_supply()
            .map(StoredDposTokenAmount::amount);

        for (ordinal, stats) in distributions.iter().enumerate() {
            let raw_start = trace.mutation_count();
            let ordinary_start = accounts.mutation_count();
            trace.reward_phase(
                1,
                stats.period,
                u64::try_from(ordinal).map_err(|_| domain("reward ordinal overflow"))?,
                true,
            );
            let reward_context = self
                .final_chain
                .minted_block_reward(self.pending_period, stats, snapshot, dynamic_total_supply)
                .map_err(|error| FinalChainNativeSessionError::Domain(error.to_string()))?;
            if let Some(total_supply_before) = reward_context.total_supply_before {
                self.serialize_aspen_distribution_start(
                    snapshot,
                    total_supply_before,
                    reward_context.current_yield,
                    trace,
                )?;
            }
            let minted = self.reconstruct_distribution_rewards(
                stats,
                reward_context.block_reward,
                snapshot,
                trace,
                accounts,
            )?;
            total_reward = total_reward
                .checked_add(minted)
                .ok_or_else(|| domain("total minted reward overflow"))?;

            if let Some(total_supply_before) = reward_context.total_supply_before {
                let total_supply_after = total_supply_before
                    .checked_add(minted)
                    .ok_or_else(|| domain("Aspen total supply overflow"))?;
                if total_supply_after.as_u256()
                    > self.final_chain.rewards_config.aspen_max_supply.as_u256()
                {
                    return Err(domain("Aspen total supply exceeds maximum supply"));
                }
                self.serialize_aspen_distribution_end(
                    snapshot,
                    total_supply_before,
                    total_supply_after,
                    reward_context.current_yield,
                    trace,
                )?;
                dynamic_total_supply = Some(total_supply_after);
            } else if self.pending_period >= self.final_chain.rewards_config.aspen_part_one_period {
                self.serialize_legacy_minted_distribution(snapshot, minted, trace)?;
            }
            trace.reward_phase(
                1,
                stats.period,
                u64::try_from(ordinal).map_err(|_| domain("reward ordinal overflow"))?,
                false,
            );
            boundaries.push(FinalChainNativeRewardsBoundary {
                phase: FinalChainNativeRewardsPhase::Distribution {
                    source_period: stats.period,
                    ordinal,
                    executed: true,
                },
                raw_start,
                raw_end: trace.mutation_count(),
                ordinary_start,
                ordinary_end: accounts.mutation_count(),
            });
        }
        Ok(total_reward)
    }

    fn reconstruct_distribution_rewards(
        &self,
        stats: &RewardsBlockDistribution,
        block_reward: DposTokenAmount,
        snapshot: &mut DposSnapshot,
        trace: &mut FinalChainNativeRawTrace<'_>,
        accounts: &mut StagedDposAccountPort,
    ) -> std::result::Result<DposTokenAmount, FinalChainNativeSessionError> {
        let block_reward = block_reward.as_u256();
        let mut dag_reward = block_reward;
        let mut vote_reward = U256::zero();
        let mut author_reward = U256::zero();
        if stats.total_votes_weight > 0 {
            dag_reward = percent_of(
                block_reward,
                self.final_chain.rewards_config.dag_proposers_reward_percent,
                "DAG proposer reward",
            )
            .map_err(|error| FinalChainNativeSessionError::Domain(error.to_string()))?;
            vote_reward = block_reward
                .checked_sub(dag_reward)
                .ok_or_else(|| domain("vote reward subtraction underflow"))?;
            let bonus = percent_of(
                block_reward,
                self.final_chain
                    .rewards_config
                    .max_block_author_reward_percent,
                "block author reward",
            )
            .map_err(|error| FinalChainNativeSessionError::Domain(error.to_string()))?;
            vote_reward = vote_reward
                .checked_sub(bonus)
                .ok_or_else(|| domain("block author reward exceeds vote reward"))?;
            let maximum = stats.max_votes_weight.max(stats.total_votes_weight);
            author_reward = if maximum == stats.total_votes_weight {
                bonus
            } else {
                let threshold = maximum
                    .checked_mul(2)
                    .and_then(|value| value.checked_div(3))
                    .and_then(|value| value.checked_add(1))
                    .ok_or_else(|| domain("reward max vote weight overflow"))?;
                let denominator = maximum
                    .checked_sub(threshold)
                    .ok_or_else(|| domain("reward max vote weight denominator underflow"))?;
                if denominator == 0 {
                    U256::zero()
                } else {
                    bonus
                        .checked_mul(U256::from(
                            stats.total_votes_weight.saturating_sub(threshold),
                        ))
                        .ok_or_else(|| domain("block author reward multiplication overflow"))?
                        / U256::from(denominator)
                }
            };
        }

        let mut total = U256::zero();
        if !author_reward.is_zero() && snapshot.total_stakes.contains_key(&stats.block_author.0) {
            let before = encode_reward_row(snapshot, stats.block_author.0);
            self.add_reward_row(snapshot, stats.block_author.0, author_reward, U256::zero())?;
            self.put_reward_row(snapshot, stats.block_author.0, &before, trace)?;
            total = total
                .checked_add(author_reward)
                .ok_or_else(|| domain("total minted reward overflow"))?;
        }

        trace.reward_map(true, true, [0; 20], 0);
        for (ordinal, (validator, validator_stats)) in stats.validators_stats.iter().enumerate() {
            let ordinal =
                u64::try_from(ordinal).map_err(|_| domain("reward validator ordinal overflow"))?;
            trace.reward_map(true, false, *validator, ordinal);
            trace.reward_fee_source(
                *validator,
                validator_stats.fees_rewards.as_u256().to_big_endian(),
            );
            let mut validator_reward = U256::zero();
            if validator_stats.dag_blocks_count > 0 {
                if stats.total_dag_blocks_count == 0 {
                    return Err(domain("reward DAG block count is zero"));
                }
                validator_reward = dag_reward
                    .checked_mul(U256::from(validator_stats.dag_blocks_count))
                    .ok_or_else(|| domain("validator DAG reward multiplication overflow"))?
                    / U256::from(stats.total_dag_blocks_count);
            }
            if validator_stats.vote_weight > 0 {
                if stats.total_votes_weight == 0 {
                    return Err(domain("reward total vote weight is zero"));
                }
                validator_reward = validator_reward
                    .checked_add(
                        vote_reward
                            .checked_mul(U256::from(validator_stats.vote_weight))
                            .ok_or_else(|| {
                                domain("validator vote reward multiplication overflow")
                            })?
                            / U256::from(stats.total_votes_weight),
                    )
                    .ok_or_else(|| domain("validator reward overflow"))?;
            }
            let validator_exists = snapshot.total_stakes.contains_key(validator);
            trace.reward_validator_exists(*validator, validator_exists);
            if validator_exists {
                let before = encode_reward_row(snapshot, *validator);
                let fee = validator_stats.fees_rewards.as_u256();
                if !fee.is_zero() {
                    accounts
                        .add_balance(
                            DPOS_CONTRACT_ADDRESS,
                            &BigUint::from_bytes_be(&u256_to_big_endian(fee)),
                        )
                        .map_err(|error| FinalChainNativeSessionError::Domain(error.to_string()))?;
                }
                self.add_reward_row(snapshot, *validator, validator_reward, fee)?;
                // Go AddValidatorRewards writes this row for every existing validator,
                // including an arithmetically unchanged zero-reward row.
                self.put_reward_row(snapshot, *validator, &before, trace)?;
                total = total
                    .checked_add(validator_reward)
                    .ok_or_else(|| domain("total minted reward overflow"))?;
            }
            trace.reward_map(false, false, *validator, ordinal);
        }
        trace.reward_map(
            false,
            true,
            [0; 20],
            u64::try_from(stats.validators_stats.len())
                .map_err(|_| domain("reward validator count overflow"))?,
        );
        // Go performs this AddBalance even when total is zero; the staged port
        // therefore emits Touch rather than dropping the lifecycle operation.
        accounts
            .add_balance(
                DPOS_CONTRACT_ADDRESS,
                &BigUint::from_bytes_be(&u256_to_big_endian(total)),
            )
            .map_err(|error| FinalChainNativeSessionError::Domain(error.to_string()))?;
        Ok(DposTokenAmount::from(total))
    }

    fn add_reward_row(
        &self,
        snapshot: &mut DposSnapshot,
        validator: [u8; 20],
        minted: U256,
        fee: U256,
    ) -> std::result::Result<(), FinalChainNativeSessionError> {
        let metadata = snapshot
            .validator_metadata
            .get(&validator)
            .ok_or_else(|| domain("selected reward validator metadata is absent"))?;
        let commission = percent_of_max_commission(minted, metadata.commission)
            .map_err(|error| FinalChainNativeSessionError::Domain(error.to_string()))?
            .checked_add(fee)
            .ok_or_else(|| domain("selected validator commission reward overflow"))?;
        let delegator = minted
            .checked_sub(
                percent_of_max_commission(minted, metadata.commission)
                    .map_err(|error| FinalChainNativeSessionError::Domain(error.to_string()))?,
            )
            .ok_or_else(|| domain("selected delegator reward subtraction underflow"))?;
        add_reward_pool(&mut snapshot.commission_rewards, validator, commission)?;
        add_reward_pool(&mut snapshot.delegator_rewards, validator, delegator)?;
        Ok(())
    }

    fn put_reward_row(
        &self,
        snapshot: &DposSnapshot,
        validator: [u8; 20],
        expected: &[u8],
        trace: &mut FinalChainNativeRawTrace<'_>,
    ) -> std::result::Result<(), FinalChainNativeSessionError> {
        let key = ConcreteStorageKey(concrete_storage_key(&[&[0, 2], &validator]));
        let current = trace.expectation(DPOS_CONTRACT_ADDRESS, key)?;
        validate_raw_value(&current, expected, "validator rewards")?;
        trace.put(
            DPOS_CONTRACT_ADDRESS,
            key,
            encode_reward_row(snapshot, validator),
        )
    }
}
