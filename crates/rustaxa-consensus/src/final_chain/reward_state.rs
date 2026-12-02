//! Staged rewards, statistics runtime, and borrowed execution facts.

use super::*;

pub(super) struct NativeRewardsExecutedInputs<'a> {
    pub(super) finalized_transactions: &'a [FinalizationTransaction],
    pub(super) finalized_dag_blocks: &'a [FinalizationDagBlock],
    pub(super) transaction_fees: &'a [([u8; 32], DposTokenAmount)],
}

pub(super) struct NativeRewardsStatsPlan {
    pub(super) fee_rewards_by_validator: BTreeMap<[u8; 20], DposTokenAmount>,
    pub(super) distribution_stats: Vec<RewardsBlockDistribution>,
    pub(super) storage_update: Option<OwnedRewardsStatsUpdate>,
    pub(super) runtime_after_commit: RewardsStatsRuntime,
    pub(super) expected_prior_head: FinalChainBlockNumber,
    pub(super) expected_runtime_generation: u64,
}

#[derive(Clone, Debug)]
pub(super) struct FinalChainRewardsStatsRuntimeState {
    pub(super) durable_head: FinalChainBlockNumber,
    pub(super) generation: u64,
    pub(super) runtime: RewardsStatsRuntime,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct DposRewardDeltas {
    pub(super) commission_rewards: BTreeMap<[u8; 20], DposTokenAmount>,
    pub(super) delegator_rewards: BTreeMap<[u8; 20], DposTokenAmount>,
    // Actual Go AddValidatorRewards calls rewrite both tuple fields, even zero.
    pub(super) reward_row_writes: BTreeSet<[u8; 20]>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct MintedRewardPlan {
    pub(super) dpos_rewards: DposRewardDeltas,
    pub(super) total_minted_reward: DposTokenAmount,
    pub(super) supply_after: AspenSupplyState,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct BlockRewardContext {
    pub(super) block_reward: DposTokenAmount,
    pub(super) total_supply_before: Option<DposTokenAmount>,
    pub(super) current_yield: AspenYield,
}

pub(super) struct OwnedRewardsStatsUpdate {
    pub(super) current_period: FinalChainBlockNumber,
    pub(super) cache_current_period: bool,
    pub(super) clear_cached_stats: bool,
    pub(super) current_block_stats_rlp: Vec<u8>,
}

impl OwnedRewardsStatsUpdate {
    pub(super) fn as_storage_update(&self) -> FinalChainRewardsStatsUpdate<'_> {
        FinalChainRewardsStatsUpdate {
            current_period: self.current_period.as_u64(),
            cache_current_period: self.cache_current_period,
            clear_cached_stats: self.clear_cached_stats,
            current_block_stats_rlp: &self.current_block_stats_rlp,
        }
    }
}
