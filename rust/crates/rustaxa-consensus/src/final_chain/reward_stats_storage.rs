//! Loads persisted reward statistics and selects interval rules.

use super::*;

pub(super) fn rewards_stats_runtime_from_storage(
    storage: &Arc<Storage>,
    rewards_config: &FinalChainRewardsConfig,
    cleanup_stale_boundary_rows: bool,
) -> Result<(FinalChainBlockNumber, RewardsStatsRuntime), anyhow::Error> {
    let (last_block_number, mut persisted_rows) = loop {
        let head_before = storage
            .final_chain()
            .meta_value(FinalChain::DB_META_LAST_NUMBER)?
            .map(|raw| decode_u64_le(&raw, "final_chain_meta/LAST_NUMBER"))
            .transpose()?
            .unwrap_or_default();
        let rows = storage.metadata().block_rewards_stats_rlp()?;
        let head_after = storage
            .final_chain()
            .meta_value(FinalChain::DB_META_LAST_NUMBER)?
            .map(|raw| decode_u64_le(&raw, "final_chain_meta/LAST_NUMBER"))
            .transpose()?
            .unwrap_or_default();
        if head_before == head_after {
            break (head_before, rows);
        }
    };
    let last_block_number = FinalChainBlockNumber::from(last_block_number);
    let frequency = rewards_distribution_frequency(
        &rewards_config.rewards_distribution_frequency,
        last_block_number,
    );
    if !last_block_number.is_genesis()
        && frequency > 1
        && last_block_number
            .as_u64()
            .is_multiple_of(u64::from(frequency))
    {
        if cleanup_stale_boundary_rows && !persisted_rows.is_empty() {
            storage.metadata().clear_block_rewards_stats()?;
            let head_after_clear = storage
                .final_chain()
                .meta_value(FinalChain::DB_META_LAST_NUMBER)?
                .map(|raw| decode_u64_le(&raw, "final_chain_meta/LAST_NUMBER"))
                .transpose()?
                .unwrap_or_default();
            if FinalChainBlockNumber::from(head_after_clear) != last_block_number {
                anyhow::bail!("FINAL_CHAIN_REWARDS_RUNTIME_STARTUP_HEAD_CHANGED");
            }
        }
        persisted_rows.clear();
    }
    let persisted_stats = persisted_rows
        .into_iter()
        .map(|(period, data)| RewardsStatsPeriodRlp { period, data })
        .collect();

    let runtime = RewardsStatsRuntime::new(
        RewardsStatsConfig {
            committee_size: rewards_config.committee_size,
            magnolia_period: rewards_config.magnolia_period.as_u64(),
            aspen_part_one_period: rewards_config.aspen_part_one_period.as_u64(),
        },
        rewards_frequency_rules(rewards_config),
        persisted_stats,
    )?;
    Ok((last_block_number, runtime))
}

pub(super) fn rewards_frequency_rules(
    rewards_config: &FinalChainRewardsConfig,
) -> Vec<RewardsFrequencyRule> {
    rewards_config
        .rewards_distribution_frequency
        .iter()
        .map(|(from_period, frequency)| RewardsFrequencyRule {
            from_period: from_period.as_u64(),
            frequency: *frequency,
        })
        .collect()
}

pub(super) fn rewards_distribution_frequency(
    rules: &[(FinalChainBlockNumber, u32)],
    period: FinalChainBlockNumber,
) -> u32 {
    rules
        .iter()
        .rev()
        .find(|(from_period, _)| *from_period <= period)
        .map(|(_, frequency)| *frequency)
        .unwrap_or(1)
}

pub(super) fn h256_from_slice(
    raw: &[u8],
    field: &str,
) -> Result<ethereum_types::H256, anyhow::Error> {
    if raw.len() != 32 {
        anyhow::bail!("invalid {field} size: expected 32, got {}", raw.len());
    }
    Ok(ethereum_types::H256::from_slice(raw))
}
