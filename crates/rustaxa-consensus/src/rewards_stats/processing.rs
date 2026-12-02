//! Accumulate reward statistics for finalized periods.

use super::*;

impl RewardsStatsRuntime {
    /// Creates a rewards-stat runtime seeded with persisted current-interval
    /// stats.
    ///
    /// Inputs:
    /// - `config`: committee and hardfork periods.
    /// - `frequency_rules`: distribution interval changes.
    /// - `persisted_stats`: legacy `BlockStats` RLP rows keyed by PBFT period.
    ///
    /// The constructor sorts rules and persisted rows by period, preserving a
    /// deterministic Rust cache while accepting storage rows in any order.
    pub fn new(
        config: RewardsStatsConfig,
        mut frequency_rules: Vec<RewardsFrequencyRule>,
        persisted_stats: Vec<RewardsStatsPeriodRlp>,
    ) -> Result<Self> {
        frequency_rules.sort_by_key(|rule| rule.from_period);
        if frequency_rules.iter().any(|rule| rule.frequency == 0) {
            bail!("REWARDS_STATS_ZERO_FREQUENCY");
        }

        Self {
            config,
            frequency_rules,
            cached_stats: BTreeMap::new(),
        }
        .with_persisted_stats(persisted_stats)
    }

    /// Restores validated nonempty interval rows into a newly constructed runtime.
    pub(crate) fn with_persisted_stats(
        mut self,
        rows: impl IntoIterator<Item = RewardsStatsPeriodRlp>,
    ) -> Result<Self> {
        for stat in rows {
            if stat.data.is_empty() {
                bail!("REWARDS_STATS_EMPTY_PERSISTED_RLP");
            }
            self.cached_stats.insert(stat.period, stat.data);
        }
        Ok(self)
    }

    /// Processes one finalized period and returns the reward-stat cache and
    /// distribution intents for that period.
    ///
    /// The runtime mutates its in-memory interval cache exactly when the legacy
    /// `rewards::Stats::processStats` would mutate `blocks_stats_`. Call
    /// `clear_committed` after the surrounding finalization commit if the plan
    /// requests `clear_cached_stats`.
    pub fn process_period(&mut self, fact: FinalizedRewardsPeriodFact) -> RewardsStatsProcessPlan {
        let current_period = fact.period;
        match self.process_period_result(fact) {
            Ok(plan) => plan,
            Err(error) => RewardsStatsProcessPlan {
                status: RewardsStatsStatus::Rejected,
                error_code: error.to_string(),
                current_period,
                cache_current_period: false,
                clear_cached_stats: false,
                current_block_stats_rlp: Vec::new(),
                distribution_stats: Vec::new(),
            },
        }
    }

    /// Processes a period with an independently authenticated C++ distribution
    /// vector. Before Aspen one, C++ iterates its unordered period map, so an
    /// ascending Rust cache alone does not establish historical order parity.
    ///
    /// `period_order` must contain every scheduled period exactly once. At and
    /// after Aspen one it must also match the runtime's ascending order. It must
    /// be empty when no distribution is due. This method preserves each row's
    /// bytes and occurrence and never normalizes reward outcomes. Invalid inputs
    /// leave the runtime unchanged, including its current-period cache entry.
    pub fn process_period_with_distribution_order(
        &mut self,
        fact: FinalizedRewardsPeriodFact,
        period_order: &[u64],
    ) -> Result<RewardsStatsProcessPlan> {
        let period = fact.period;
        let mut candidate = self.clone();
        let mut plan = candidate.process_period_result(fact)?;
        let actual = plan
            .distribution_stats
            .iter()
            .map(|row| row.period)
            .collect::<Vec<_>>();
        let requested = period_order.iter().copied().collect::<BTreeSet<_>>();
        if requested.len() != period_order.len()
            || requested != actual.iter().copied().collect::<BTreeSet<_>>()
        {
            bail!("REWARDS_STATS_DISTRIBUTION_ORDER_MEMBERSHIP");
        }
        if period >= self.config.aspen_part_one_period && actual != period_order {
            bail!("REWARDS_STATS_POST_ASPEN_DISTRIBUTION_ORDER");
        }
        let mut rows = plan
            .distribution_stats
            .into_iter()
            .map(|row| (row.period, row))
            .collect::<BTreeMap<_, _>>();
        plan.distribution_stats = period_order
            .iter()
            .map(|period| {
                rows.remove(period)
                    .expect("validated complete distribution order")
            })
            .collect();
        *self = candidate;
        Ok(plan)
    }

    /// Clears the in-memory rewards interval cache when the committed period is
    /// a distribution boundary.
    ///
    /// The method mirrors `rewards::Stats::clear`: frequency-one periods do not
    /// hold cache state, and non-boundary periods leave the cache intact.
    pub fn clear_committed(&mut self, current_period: u64) {
        if self.is_distribution_boundary(current_period) {
            self.cached_stats.clear();
        }
    }

    /// Returns the currently cached rewards-stat rows as legacy RLP payloads.
    ///
    /// The snapshot is sorted by PBFT period and cloned from the runtime state.
    /// Callers use it to rebuild temporary compatibility sidecars without
    /// reading `DbStorage` or decoding storage columns in C++.
    pub fn cached_stats_rlp(&self) -> Vec<RewardsStatsPeriodRlp> {
        self.cached_stats
            .iter()
            .map(|(period, data)| RewardsStatsPeriodRlp {
                period: *period,
                data: data.clone(),
            })
            .collect()
    }

    fn process_period_result(
        &mut self,
        fact: FinalizedRewardsPeriodFact,
    ) -> Result<RewardsStatsProcessPlan> {
        let current_period = fact.period;
        let frequency = self.rewards_distribution_frequency(current_period);
        let block_stats_rlp = self.block_stats(fact)?.to_rlp();

        if frequency == 1 {
            return Ok(RewardsStatsProcessPlan {
                status: RewardsStatsStatus::Applied,
                error_code: String::new(),
                current_period,
                cache_current_period: false,
                clear_cached_stats: false,
                current_block_stats_rlp: block_stats_rlp.clone(),
                distribution_stats: vec![RewardsStatsPeriodRlp {
                    period: current_period,
                    data: block_stats_rlp,
                }],
            });
        }

        self.cached_stats
            .insert(current_period, block_stats_rlp.clone());

        if !current_period.is_multiple_of(u64::from(frequency)) {
            return Ok(RewardsStatsProcessPlan {
                status: RewardsStatsStatus::Applied,
                error_code: String::new(),
                current_period,
                cache_current_period: true,
                clear_cached_stats: false,
                current_block_stats_rlp: block_stats_rlp,
                distribution_stats: Vec::new(),
            });
        }

        let distribution_stats = self
            .cached_stats
            .iter()
            .map(|(period, data)| RewardsStatsPeriodRlp {
                period: *period,
                data: data.clone(),
            })
            .collect();
        Ok(RewardsStatsProcessPlan {
            status: RewardsStatsStatus::Applied,
            error_code: String::new(),
            current_period,
            cache_current_period: false,
            clear_cached_stats: true,
            current_block_stats_rlp: block_stats_rlp,
            distribution_stats,
        })
    }

    /// Returns whether the active interval ends at this period and its cache can be cleared.
    pub(crate) fn is_distribution_boundary(&self, period: u64) -> bool {
        let frequency = self.rewards_distribution_frequency(period);
        frequency > 1 && period.is_multiple_of(u64::from(frequency))
    }

    pub(super) fn rewards_distribution_frequency(&self, period: u64) -> u32 {
        self.frequency_rules
            .iter()
            .rev()
            .find(|rule| rule.from_period <= period)
            .map(|rule| rule.frequency)
            .unwrap_or(1)
    }

    pub(super) fn block_stats(&self, fact: FinalizedRewardsPeriodFact) -> Result<BlockStats> {
        let dpos_vote_count = if fact.cert_votes.is_empty() {
            u64::from(self.config.committee_size)
        } else {
            fact.dpos_eligible_total_vote_count
        };
        let mut stats = BlockStats {
            block_author: fact.block_author,
            blocks_per_year: fact.blocks_per_year,
            validators_stats: BTreeMap::new(),
            total_dag_blocks_count: 0,
            total_votes_weight: 0,
            max_votes_weight: u64::from(self.config.committee_size).min(dpos_vote_count),
        };

        let include_fees = fact.period >= self.config.magnolia_period;
        let mut fee_by_tx = BTreeMap::<H256, DposTokenAmount>::new();
        for tx in &fact.transactions {
            let fee = if include_fees {
                tx.gas_price
                    .checked_mul(U256::from(tx.gas_used))
                    .ok_or_else(|| anyhow!("REWARDS_STATS_FEE_OVERFLOW"))?
            } else {
                U256::zero()
            };
            fee_by_tx.insert(tx.hash, DposTokenAmount::from(fee));
        }

        if fact.period >= self.config.aspen_part_one_period {
            Self::process_dag_blocks_aspen(&mut stats, &fact.dag_blocks, &mut fee_by_tx)?;
        } else {
            Self::process_dag_blocks(&mut stats, &fact.dag_blocks, &mut fee_by_tx)?;
        }

        for vote in fact.cert_votes {
            Self::add_vote(&mut stats, vote)?;
        }

        Ok(stats)
    }

    fn process_dag_blocks(
        stats: &mut BlockStats,
        dag_blocks: &[RewardDagBlockFact],
        fee_by_tx: &mut BTreeMap<H256, DposTokenAmount>,
    ) -> Result<()> {
        for dag_block in dag_blocks {
            let mut has_unique_transactions = false;
            for tx_hash in &dag_block.transaction_hashes {
                if Self::add_transaction(stats, *tx_hash, dag_block.author, fee_by_tx)? {
                    has_unique_transactions = true;
                }
            }
            if has_unique_transactions {
                let validator_stats = stats.validators_stats.entry(dag_block.author).or_default();
                validator_stats.dag_blocks_count = validator_stats
                    .dag_blocks_count
                    .checked_add(1)
                    .context("REWARDS_STATS_DAG_BLOCK_COUNT_OVERFLOW")?;
                stats.total_dag_blocks_count = stats
                    .total_dag_blocks_count
                    .checked_add(1)
                    .context("REWARDS_STATS_TOTAL_DAG_BLOCK_COUNT_OVERFLOW")?;
            }
        }
        Ok(())
    }

    fn process_dag_blocks_aspen(
        stats: &mut BlockStats,
        dag_blocks: &[RewardDagBlockFact],
        fee_by_tx: &mut BTreeMap<H256, DposTokenAmount>,
    ) -> Result<()> {
        let min_difficulty = dag_blocks
            .iter()
            .map(|dag_block| dag_block.difficulty)
            .min()
            .unwrap_or(u16::MAX);

        for dag_block in dag_blocks {
            if dag_block.difficulty == min_difficulty {
                let validator_stats = stats.validators_stats.entry(dag_block.author).or_default();
                validator_stats.dag_blocks_count = validator_stats
                    .dag_blocks_count
                    .checked_add(1)
                    .context("REWARDS_STATS_DAG_BLOCK_COUNT_OVERFLOW")?;
                stats.total_dag_blocks_count = stats
                    .total_dag_blocks_count
                    .checked_add(1)
                    .context("REWARDS_STATS_TOTAL_DAG_BLOCK_COUNT_OVERFLOW")?;
            }
            for tx_hash in &dag_block.transaction_hashes {
                Self::add_transaction(stats, *tx_hash, dag_block.author, fee_by_tx)?;
            }
        }
        Ok(())
    }

    fn add_transaction(
        stats: &mut BlockStats,
        tx_hash: H256,
        validator: H160,
        fee_by_tx: &mut BTreeMap<H256, DposTokenAmount>,
    ) -> Result<bool> {
        let Some(fee) = fee_by_tx.remove(&tx_hash) else {
            return Ok(false);
        };
        let validator_stats = stats.validators_stats.entry(validator).or_default();
        validator_stats.fees_rewards = validator_stats
            .fees_rewards
            .checked_add(fee)
            .ok_or_else(|| anyhow!("REWARDS_STATS_VALIDATOR_FEE_OVERFLOW"))?;
        Ok(true)
    }

    fn add_vote(stats: &mut BlockStats, vote: RewardCertVoteFact) -> Result<()> {
        if vote.weight == 0 {
            bail!("REWARDS_STATS_ZERO_VOTE_WEIGHT");
        }
        let validator_stats = stats.validators_stats.entry(vote.voter).or_default();
        if validator_stats.vote_weight != 0 {
            bail!("REWARDS_STATS_DUPLICATE_VOTER");
        }
        stats.total_votes_weight = stats
            .total_votes_weight
            .checked_add(vote.weight)
            .context("REWARDS_STATS_TOTAL_VOTE_WEIGHT_OVERFLOW")?;
        validator_stats.vote_weight = vote.weight;
        Ok(())
    }
}
