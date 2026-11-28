//! Deterministic rewards-statistics planning for finalized PBFT periods.
//!
//! This module owns the storage-free calculation previously embedded in the C++
//! `rewards::BlockStats` and `rewards::Stats` classes. Callers provide already
//! materialized period facts: PBFT author, finalized transactions with gas
//! usage, finalized DAG block authors/difficulties, cert-vote weights, DPoS
//! total vote count, and hardfork/frequency configuration. The planner returns
//! legacy-compatible `BlockStats` RLP bytes plus explicit cache/clear intents.
//!
//! The module intentionally does not distribute rewards or mutate account state.
//! Callers that own staged final-chain state can decode the legacy distribution
//! rows into typed reward inputs and apply the side effects in their own atomic
//! persistence boundary.

mod processing;

use anyhow::{Context, Result, anyhow, bail};
use ethereum_types::{H160, H256, U256};
use rlp::{Rlp, RlpStream};
use rustaxa_storage::Storage;
use rustaxa_types::{DposTokenAmount, FinalChainGas};
use std::collections::{BTreeMap, BTreeSet};

/// Hardfork and committee configuration used by reward-stat planning.
///
/// `magnolia_period` gates fee rewards: periods below this value preserve the
/// legacy zero-fee behavior. `aspen_part_one_period` gates DAG-block rewards:
/// periods at or above this value count minimum-difficulty DAG blocks instead
/// of first unique transaction inclusion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RewardsStatsConfig {
    pub committee_size: u32,
    pub magnolia_period: u64,
    pub aspen_part_one_period: u64,
}

/// Rewards distribution frequency rule active from `from_period` onward.
///
/// Rules mirror `HardforksConfig::rewards_distribution_frequency`: if no rule
/// starts at or before a period, the effective frequency is one block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RewardsFrequencyRule {
    pub from_period: u64,
    pub frequency: u32,
}

/// Transaction fee fact for one finalized transaction in a PBFT period.
///
/// `gas_price` is the canonical transaction gas price and `gas_used` is the
/// typed post-execution gas usage supplied by FinalChain execution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RewardTransactionFact {
    pub hash: H256,
    pub gas_price: U256,
    pub gas_used: FinalChainGas,
}

/// Finalized DAG block fact needed for reward-stat calculation.
///
/// Transaction hashes are in the legacy DAG block order. Hashes that are not
/// part of the finalized PBFT transaction list are ignored by the fee map.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RewardDagBlockFact {
    pub author: H160,
    pub difficulty: u16,
    pub transaction_hashes: Vec<H256>,
}

/// Previous-block cert-vote fact used for validator vote-weight rewards.
///
/// `period` is carried for bridge parity with the C++ vote sidecar; the planner
/// uses the caller-supplied DPoS total vote count and does not perform DPoS
/// queries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RewardCertVoteFact {
    pub voter: H160,
    pub weight: u64,
    pub period: u64,
}

/// Complete rewards-stat input for one finalized PBFT period.
///
/// The fact is intentionally plain and side-effect free. It can be built from
/// C++ sidecars today and from Rust period/final-chain domains later without
/// changing the reward-stat planner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FinalizedRewardsPeriodFact {
    pub period: u64,
    pub block_author: H160,
    pub blocks_per_year: u32,
    pub dpos_eligible_total_vote_count: u64,
    pub transactions: Vec<RewardTransactionFact>,
    pub dag_blocks: Vec<RewardDagBlockFact>,
    pub cert_votes: Vec<RewardCertVoteFact>,
}

/// Status for one rewards-stat planning operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RewardsStatsStatus {
    Applied,
    Rejected,
}

impl RewardsStatsStatus {
    pub fn as_u8(self) -> u8 {
        match self {
            RewardsStatsStatus::Applied => 0,
            RewardsStatsStatus::Rejected => 1,
        }
    }
}

/// One legacy-compatible block-stat payload keyed by PBFT period.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RewardsStatsPeriodRlp {
    pub period: u64,
    pub data: Vec<u8>,
}

/// Per-validator facts decoded from legacy `BlockStats` distribution RLP.
///
/// The values are the deterministic activity counters and fee ownership used
/// by reward distribution. They intentionally do not mutate account or DPoS
/// state; FinalChain decides how to split rewards across validator commission,
/// delegator pools, and executable account balance.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RewardsValidatorDistribution {
    pub dag_blocks_count: u32,
    pub vote_weight: u64,
    pub fees_rewards: DposTokenAmount,
}

/// One finalized period's reward-distribution inputs decoded from legacy
/// `BlockStats` RLP.
///
/// This is a typed view over the compatibility payload already returned to C++
/// shims. It preserves per-period boundaries because legacy StateAPI reward
/// distribution runs once per cached block stat at distribution time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RewardsBlockDistribution {
    pub period: u64,
    pub block_author: H160,
    pub blocks_per_year: u32,
    pub validators_stats: BTreeMap<[u8; 20], RewardsValidatorDistribution>,
    pub total_dag_blocks_count: u32,
    pub total_votes_weight: u64,
    pub max_votes_weight: u64,
}

/// Plan returned after processing one finalized period.
///
/// `current_block_stats_rlp` is always set on success. When
/// `cache_current_period` is true, callers should persist that RLP under
/// `current_period` in the block-reward stats column. When
/// `clear_cached_stats` is true, callers should clear persisted cached stats
/// after the surrounding finalization batch has committed and should return
/// `distribution_stats` to the existing reward-distribution API.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RewardsStatsProcessPlan {
    pub status: RewardsStatsStatus,
    pub error_code: String,
    pub current_period: u64,
    pub cache_current_period: bool,
    pub clear_cached_stats: bool,
    pub current_block_stats_rlp: Vec<u8>,
    pub distribution_stats: Vec<RewardsStatsPeriodRlp>,
}

/// In-memory rewards-stat runtime holding the current rewards interval cache.
///
/// The runtime accepts legacy persisted `BlockStats` RLP on construction so
/// restart recovery can keep using existing storage rows until Rust owns the
/// full final-chain lifecycle.
#[derive(Clone, Debug)]
pub struct RewardsStatsRuntime {
    config: RewardsStatsConfig,
    frequency_rules: Vec<RewardsFrequencyRule>,
    cached_stats: BTreeMap<u64, Vec<u8>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct ValidatorStats {
    dag_blocks_count: u32,
    vote_weight: u64,
    fees_rewards: DposTokenAmount,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct BlockStats {
    block_author: H160,
    blocks_per_year: u32,
    validators_stats: BTreeMap<H160, ValidatorStats>,
    total_dag_blocks_count: u32,
    total_votes_weight: u64,
    max_votes_weight: u64,
}

/// Creates a rewards-stat runtime seeded from native Rust storage.
///
/// Inputs:
/// - `storage`: native Rust storage handle.
/// - `config` and `frequency_rules`: deterministic rewards-stat configuration.
/// - `last_block_number`: legacy recovery cursor. When it is already on a
///   distribution boundary, persisted interval rows are ignored because the
///   runtime cache should restart empty.
///
/// Edge behavior:
/// - Storage rows are loaded directly from `rustaxa-storage`.
/// - If `last_block_number` is already on a distribution boundary, stale
///   interval rows are deleted through `rustaxa-storage` before the runtime is
///   returned, matching legacy restart recovery with Rust-owned storage.
pub fn rewards_stats_runtime_from_storage(
    storage: &Storage,
    config: RewardsStatsConfig,
    frequency_rules: Vec<RewardsFrequencyRule>,
    last_block_number: u64,
) -> Result<RewardsStatsRuntime> {
    let should_ignore_persisted = last_block_number != 0
        && rewards_distribution_frequency(&frequency_rules, last_block_number).is_some_and(
            |frequency| frequency > 1 && last_block_number.is_multiple_of(u64::from(frequency)),
        );
    let persisted_stats = if should_ignore_persisted {
        storage
            .metadata()
            .clear_block_rewards_stats()
            .context("REWARDS_STATS_STARTUP_CLEAR")?;
        Vec::new()
    } else {
        storage
            .metadata()
            .block_rewards_stats_rlp()
            .context("REWARDS_STATS_LOAD_PERSISTED")?
            .into_iter()
            .map(|(period, data)| RewardsStatsPeriodRlp { period, data })
            .collect()
    };

    RewardsStatsRuntime::new(config, frequency_rules, persisted_stats)
}

fn rewards_distribution_frequency(rules: &[RewardsFrequencyRule], period: u64) -> Option<u32> {
    if rules.is_empty() {
        return Some(1);
    }
    Some(
        rules
            .iter()
            .rev()
            .find(|rule| rule.from_period <= period)
            .map(|rule| rule.frequency)
            .unwrap_or(1),
    )
}

impl BlockStats {
    fn to_rlp(&self) -> Vec<u8> {
        let mut stream = RlpStream::new_list(6);
        stream.append(&self.block_author);
        stream.append(&self.blocks_per_year);
        stream.begin_list(self.validators_stats.len());
        for (validator, stats) in &self.validators_stats {
            stream.begin_list(2);
            stream.append(validator);
            stats.rlp_append(&mut stream);
        }
        stream.append(&self.total_dag_blocks_count);
        stream.append(&self.total_votes_weight);
        stream.append(&self.max_votes_weight);
        stream.out().to_vec()
    }
}

impl ValidatorStats {
    fn rlp_append(&self, stream: &mut RlpStream) {
        stream.begin_list(3);
        stream.append(&self.dag_blocks_count);
        stream.append(&self.vote_weight);
        stream.append(&self.fees_rewards.as_u256());
    }
}

/// Decodes legacy distribution-stat RLP rows into typed Rust reward inputs.
///
/// Inputs are the exact `distribution_stats` rows from
/// `RewardsStatsProcessPlan`. Malformed RLP, truncated validator entries, or
/// duplicate validators inside one row are returned as errors so callers do not
/// silently compute rewards from partial facts.
pub fn decode_rewards_block_distributions(
    distribution_stats: &[RewardsStatsPeriodRlp],
) -> Result<Vec<RewardsBlockDistribution>> {
    distribution_stats
        .iter()
        .map(|stats| decode_rewards_block_distribution(stats.period, &stats.data))
        .collect()
}

fn decode_rewards_block_distribution(period: u64, data: &[u8]) -> Result<RewardsBlockDistribution> {
    let block_stats = Rlp::new(data);
    anyhow::ensure!(
        block_stats.item_count()? == 6,
        "REWARDS_STATS_BLOCK_RLP_ITEM_COUNT"
    );
    let validators = block_stats.at(2)?;
    let mut validators_stats = BTreeMap::new();
    for entry in validators.iter() {
        anyhow::ensure!(
            entry.item_count()? == 2,
            "REWARDS_STATS_VALIDATOR_ENTRY_ITEM_COUNT"
        );
        let validator = entry.val_at::<H160>(0)?.0;
        let stats = entry.at(1)?;
        anyhow::ensure!(
            stats.item_count()? == 3,
            "REWARDS_STATS_VALIDATOR_STATS_ITEM_COUNT"
        );
        let replaced = validators_stats.insert(
            validator,
            RewardsValidatorDistribution {
                dag_blocks_count: stats.val_at(0)?,
                vote_weight: stats.val_at(1)?,
                fees_rewards: DposTokenAmount::from(stats.val_at::<U256>(2)?),
            },
        );
        anyhow::ensure!(replaced.is_none(), "REWARDS_STATS_DUPLICATE_VALIDATOR_RLP");
    }

    Ok(RewardsBlockDistribution {
        period,
        block_author: block_stats.val_at(0)?,
        blocks_per_year: block_stats.val_at(1)?,
        validators_stats,
        total_dag_blocks_count: block_stats.val_at(3)?,
        total_votes_weight: block_stats.val_at(4)?,
        max_votes_weight: block_stats.val_at(5)?,
    })
}

#[cfg(test)]
mod tests;
