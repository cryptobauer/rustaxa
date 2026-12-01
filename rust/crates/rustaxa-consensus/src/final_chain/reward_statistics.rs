//! Plans and installs FinalChain rewards-statistics interval updates.

use super::*;

impl FinalChain {
    /// Binds an exact independently captured pre-Aspen C++ scheduling vector to
    /// one fixture distribution. Runtime processing checks complete membership
    /// and preserves every supplied period occurrence without normalization.
    #[cfg(feature = "synthetic-fixtures")]
    pub fn configure_synthetic_legacy_distribution_order(
        &self,
        period: u64,
        order: Vec<u64>,
    ) -> Result<(), anyhow::Error> {
        let frequency = rewards_distribution_frequency(
            &self.rewards_config.rewards_distribution_frequency,
            period.into(),
        );
        anyhow::ensure!(
            period < self.rewards_config.aspen_part_one_period.as_u64(),
            "SYNTHETIC_LEGACY_ORDER_SCOPE"
        );
        // Frequency one already has the deterministic current-period singleton.
        // Authenticate that input without installing a fixture order override.
        if frequency == 1 {
            anyhow::ensure!(order == [period], "SYNTHETIC_LEGACY_ORDER_MEMBERSHIP");
            return Ok(());
        }
        anyhow::ensure!(
            frequency > 1 && period.is_multiple_of(u64::from(frequency)),
            "SYNTHETIC_LEGACY_ORDER_SCOPE"
        );
        let unique = order.iter().copied().collect::<BTreeSet<_>>();
        anyhow::ensure!(
            !order.is_empty() && unique.len() == order.len() && unique.last() == Some(&period),
            "SYNTHETIC_LEGACY_ORDER_MEMBERSHIP"
        );
        self.synthetic_legacy_distribution_orders
            .lock()
            .map_err(|_| anyhow::anyhow!("synthetic distribution order lock"))?
            .insert(period, order);
        Ok(())
    }

    /// Plans the rewards-stat mutation for one validated external-EVM report.
    ///
    /// The live runtime is cloned while its mutex is held briefly. DPoS and
    /// storage reads, deterministic planning, and all executor work happen
    /// outside that lock. The returned plan is bound to the observed head and
    /// runtime generation and remains owned by the execution session.
    pub(crate) fn plan_external_evm_rewards_stats(
        &self,
        request_id: [u8; 32],
        mut fact: FinalizedRewardsPeriodFact,
    ) -> Result<FinalChainPreparedExternalEvmRewardsStatsPlan, anyhow::Error> {
        let expected_prior_head = self.last_block_number_typed()?;
        if fact.period
            != expected_prior_head
                .checked_next()
                .ok_or_else(|| anyhow::anyhow!("final-chain last block overflow"))?
                .as_u64()
        {
            anyhow::bail!("FINAL_CHAIN_EVM_REWARDS_HEAD_MISMATCH");
        }
        fact.dpos_eligible_total_vote_count = if let Some(vote) = fact.cert_votes.first() {
            self.dpos_eligible_total_vote_count(vote.period.saturating_sub(1).into())?
        } else {
            u64::from(self.rewards_config.committee_size)
        };
        let (expected_runtime_generation, mut runtime) = {
            let state = self
                .rewards_stats_runtime
                .lock()
                .map_err(|_| anyhow::anyhow!("final-chain rewards stats runtime lock poisoned"))?;
            if state.durable_head != expected_prior_head {
                anyhow::bail!("FINAL_CHAIN_EVM_REWARDS_RUNTIME_HEAD_MISMATCH");
            }
            (state.generation, state.runtime.clone())
        };
        #[cfg(feature = "synthetic-fixtures")]
        let plan = if let Some(order) = self
            .synthetic_legacy_distribution_orders
            .lock()
            .map_err(|_| anyhow::anyhow!("synthetic distribution order lock"))?
            .get(&fact.period)
        {
            runtime.process_period_with_distribution_order(fact, order)?
        } else {
            runtime.process_period(fact)
        };
        #[cfg(not(feature = "synthetic-fixtures"))]
        let plan = runtime.process_period(fact);
        if plan.status != RewardsStatsStatus::Applied {
            anyhow::bail!("{}", plan.error_code);
        }
        if self.last_block_number_typed()? != expected_prior_head {
            anyhow::bail!("FINAL_CHAIN_EVM_REWARDS_HEAD_CHANGED");
        }
        let state = self
            .rewards_stats_runtime
            .lock()
            .map_err(|_| anyhow::anyhow!("final-chain rewards stats runtime lock poisoned"))?;
        if state.durable_head != expected_prior_head {
            anyhow::bail!("FINAL_CHAIN_EVM_REWARDS_RUNTIME_HEAD_CHANGED");
        }
        if state.generation != expected_runtime_generation {
            anyhow::bail!("FINAL_CHAIN_EVM_REWARDS_RUNTIME_CHANGED");
        }
        Ok(FinalChainPreparedExternalEvmRewardsStatsPlan {
            request_id,
            period: plan.current_period.into(),
            expected_prior_head,
            expected_runtime_generation,
            distribution_stats: plan.distribution_stats,
            storage_update: FinalChainExternalEvmRewardsStatsUpdate {
                current_period: plan.current_period.into(),
                cache_current_period: plan.cache_current_period,
                clear_cached_stats: plan.clear_cached_stats,
                current_block_stats_rlp: if plan.cache_current_period {
                    plan.current_block_stats_rlp
                } else {
                    Vec::new()
                },
            },
        })
    }

    /// Revalidates a session-owned rewards plan immediately before publication
    /// preparation and returns its Rust-owned storage mutation.
    pub(crate) fn validate_external_evm_rewards_stats_plan(
        &self,
        plan: &FinalChainPreparedExternalEvmRewardsStatsPlan,
    ) -> Result<FinalChainExternalEvmRewardsStatsUpdate, anyhow::Error> {
        if plan.period
            != plan
                .expected_prior_head
                .checked_next()
                .ok_or_else(|| anyhow::anyhow!("final-chain last block overflow"))?
            || self.last_block_number_typed()? != plan.expected_prior_head
        {
            anyhow::bail!("FINAL_CHAIN_EVM_REWARDS_HEAD_MISMATCH");
        }
        let state = self
            .rewards_stats_runtime
            .lock()
            .map_err(|_| anyhow::anyhow!("final-chain rewards stats runtime lock poisoned"))?;
        if state.durable_head != plan.expected_prior_head {
            anyhow::bail!("FINAL_CHAIN_EVM_REWARDS_RUNTIME_HEAD_MISMATCH");
        }
        if state.generation != plan.expected_runtime_generation {
            anyhow::bail!("FINAL_CHAIN_EVM_REWARDS_RUNTIME_GENERATION_MISMATCH");
        }
        Ok(plan.storage_update.clone())
    }

    pub(super) fn verify_external_evm_rewards_stats_update(
        &self,
        update: &FinalChainExternalEvmRewardsStatsUpdate,
    ) -> Result<bool, anyhow::Error> {
        let rows = self.storage.metadata().block_rewards_stats_rlp()?;
        if update.clear_cached_stats {
            return Ok(rows.is_empty());
        }
        if update.cache_current_period {
            return Ok(rows.iter().any(|(period, data)| {
                *period == update.current_period.as_u64() && *data == update.current_block_stats_rlp
            }));
        }
        Ok(true)
    }

    pub(super) fn reload_rewards_stats_runtime_after_publication(
        &self,
    ) -> Result<(), anyhow::Error> {
        let (durable_head, runtime) =
            rewards_stats_runtime_from_storage(&self.storage, &self.rewards_config, false)?;
        self.install_rewards_stats_runtime_snapshot(durable_head, runtime)?;
        Ok(())
    }

    pub(super) fn install_rewards_stats_runtime_snapshot(
        &self,
        durable_head: FinalChainBlockNumber,
        runtime: RewardsStatsRuntime,
    ) -> Result<bool, anyhow::Error> {
        let mut state = self
            .rewards_stats_runtime
            .lock()
            .map_err(|_| anyhow::anyhow!("final-chain rewards stats runtime lock poisoned"))?;
        if durable_head < state.durable_head {
            return Ok(false);
        }
        state.durable_head = durable_head;
        state.runtime = runtime;
        state.generation = state.generation.wrapping_add(1);
        Ok(true)
    }

    /// Plans rewards-stat lifecycle work for one native finalized period.
    ///
    /// The returned plan contains DPoS commission rewards extracted from the
    /// planner's distribution stats, a storage cache intent for the finalization
    /// batch, and the rewards runtime state that should replace the live runtime
    /// only after the surrounding finalization writes commit.
    pub(super) fn native_rewards_stats_plan(
        &self,
        pbft: &rustaxa_types::PbftBlockMetadata,
        block_number: FinalChainBlockNumber,
        executed: NativeRewardsExecutedInputs<'_>,
        blocks_per_year: u32,
        cert_votes: Vec<RewardCertVoteFact>,
    ) -> Result<NativeRewardsStatsPlan, anyhow::Error> {
        let NativeRewardsExecutedInputs {
            finalized_transactions,
            finalized_dag_blocks,
            transaction_fees,
        } = executed;

        let expected_prior_head = self.last_block_number_typed()?;
        let expected_next_head = expected_prior_head
            .checked_next()
            .ok_or_else(|| anyhow::anyhow!("final-chain last block overflow"))?;
        if expected_next_head != block_number {
            anyhow::bail!("FINAL_CHAIN_NATIVE_REWARDS_HEAD_MISMATCH");
        }
        let mut gas_by_hash = HashMap::new();
        if !transaction_fees.is_empty() {
            for transaction in finalized_transactions {
                gas_by_hash
                    .entry(transaction.hash)
                    .or_insert((transaction.gas_price.as_u256(), FinalChainGas::ZERO));
            }
            for (hash, fee) in transaction_fees {
                let (price, gas_used) = gas_by_hash
                    .get_mut(hash)
                    .ok_or_else(|| anyhow::anyhow!("missing transaction for executed fee hash"))?;
                *gas_used = gas_used_from_fee(fee.as_u256(), *price)?;
            }
        }

        let dpos_eligible_total_vote_count = if let Some(vote) = cert_votes.first() {
            self.dpos_eligible_total_vote_count(vote.period.saturating_sub(1).into())?
        } else {
            u64::from(self.rewards_config.committee_size)
        };
        let fact = FinalizedRewardsPeriodFact {
            period: block_number.as_u64(),
            block_author: pbft.author,
            blocks_per_year,
            dpos_eligible_total_vote_count,
            transactions: finalized_transactions
                .iter()
                .map(|transaction| RewardTransactionFact {
                    hash: H256::from(transaction.hash),
                    gas_price: transaction.gas_price.as_u256(),
                    gas_used: gas_by_hash
                        .get(&transaction.hash)
                        .map_or(FinalChainGas::ZERO, |(_, gas)| *gas),
                })
                .collect(),
            dag_blocks: finalized_dag_blocks
                .iter()
                .map(|dag_block| RewardDagBlockFact {
                    author: dag_block.author.into(),
                    difficulty: dag_block.difficulty,
                    transaction_hashes: dag_block
                        .transaction_hashes
                        .iter()
                        .copied()
                        .map(H256::from)
                        .collect(),
                })
                .collect(),
            cert_votes,
        };
        let (expected_runtime_generation, mut runtime) = {
            let state = self
                .rewards_stats_runtime
                .lock()
                .map_err(|_| anyhow::anyhow!("final-chain rewards stats runtime lock poisoned"))?;
            if state.durable_head != expected_prior_head {
                anyhow::bail!("FINAL_CHAIN_NATIVE_REWARDS_RUNTIME_HEAD_MISMATCH");
            }
            (state.generation, state.runtime.clone())
        };
        let plan = runtime.process_period(fact);
        if plan.status != RewardsStatsStatus::Applied {
            anyhow::bail!(
                "Rust FinalChain::finalize rewards stats rejected period {}: {}",
                plan.current_period,
                plan.error_code
            );
        }
        let distribution_stats = decode_rewards_block_distributions(&plan.distribution_stats)?;
        let fee_rewards_by_validator = fee_rewards_from_distribution_stats(&distribution_stats)?;
        let storage_update = (plan.cache_current_period || plan.clear_cached_stats).then(|| {
            OwnedRewardsStatsUpdate {
                current_period: plan.current_period.into(),
                cache_current_period: plan.cache_current_period,
                clear_cached_stats: plan.clear_cached_stats,
                current_block_stats_rlp: plan.current_block_stats_rlp,
            }
        });
        if plan.clear_cached_stats {
            runtime.clear_committed(plan.current_period);
        }
        Ok(NativeRewardsStatsPlan {
            fee_rewards_by_validator,
            distribution_stats,
            storage_update,
            runtime_after_commit: runtime,
            expected_prior_head,
            expected_runtime_generation,
        })
    }

    pub(super) fn commit_rewards_stats_runtime(
        &self,
        committed_head: FinalChainBlockNumber,
        runtime_after_commit: RewardsStatsRuntime,
        expected_prior_head: FinalChainBlockNumber,
        expected_runtime_generation: u64,
    ) -> Result<bool, anyhow::Error> {
        if self.last_block_number_typed()? != committed_head {
            anyhow::bail!("FINAL_CHAIN_NATIVE_REWARDS_COMMITTED_HEAD_MISMATCH");
        }
        let mut state = self
            .rewards_stats_runtime
            .lock()
            .map_err(|_| anyhow::anyhow!("final-chain rewards stats runtime lock poisoned"))?;
        if state.durable_head > committed_head {
            return Ok(false);
        }
        if state.durable_head != expected_prior_head
            || state.generation != expected_runtime_generation
        {
            anyhow::bail!("FINAL_CHAIN_NATIVE_REWARDS_RUNTIME_CHANGED");
        }
        state.durable_head = committed_head;
        state.runtime = runtime_after_commit;
        state.generation = state.generation.wrapping_add(1);
        Ok(true)
    }
}
