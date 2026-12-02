//! Aggregates block fees and computes validator pool deltas.

use super::*;

pub(super) fn fee_rewards_from_distribution_stats(
    distribution_stats: &[RewardsBlockDistribution],
) -> Result<BTreeMap<[u8; 20], DposTokenAmount>, anyhow::Error> {
    let mut rewards = BTreeMap::new();
    for stats in distribution_stats {
        for (validator, validator_stats) in &stats.validators_stats {
            if !validator_stats.fees_rewards.is_zero() {
                merge_reward_value(&mut rewards, *validator, validator_stats.fees_rewards)?;
            }
        }
    }
    Ok(rewards)
}

/// Matches StateAPI reward distribution by dropping fee rewards for validators
/// that disappeared during the delayed consensus-eligibility window.
pub(super) fn retain_existing_validator_fee_rewards(
    rewards: &mut BTreeMap<[u8; 20], DposTokenAmount>,
    snapshot: &DposSnapshot,
) {
    rewards.retain(|validator, _| snapshot.total_stakes.contains_key(validator));
}

pub(super) fn merge_reward_map(
    target: &mut BTreeMap<[u8; 20], DposTokenAmount>,
    source: &BTreeMap<[u8; 20], DposTokenAmount>,
) -> Result<(), anyhow::Error> {
    for (validator, reward) in source {
        merge_reward_value(target, *validator, *reward)?;
    }
    Ok(())
}

pub(super) fn merge_reward_value(
    target: &mut BTreeMap<[u8; 20], DposTokenAmount>,
    validator: [u8; 20],
    reward: DposTokenAmount,
) -> Result<(), anyhow::Error> {
    if reward.is_zero() {
        return Ok(());
    }
    let current = target
        .entry(validator)
        .or_insert_with(DposTokenAmount::zero);
    *current = current
        .checked_add(reward)
        .ok_or_else(|| anyhow::anyhow!("validator reward delta overflow"))?;
    Ok(())
}

pub(super) fn apply_reward_map(
    target: &mut DposRewardPools,
    rewards: BTreeMap<[u8; 20], DposTokenAmount>,
    overflow_message: &'static str,
) -> Result<(), anyhow::Error> {
    for (validator, reward) in rewards {
        if reward.is_zero() {
            continue;
        }
        let current = target
            .get(&validator)
            .map(StoredDposTokenAmount::amount)
            .unwrap_or_default();
        target.insert(
            validator,
            StoredDposTokenAmount::canonical_after_mutation(
                current
                    .checked_add(reward)
                    .ok_or_else(|| anyhow::anyhow!(overflow_message))?,
            ),
        );
    }
    Ok(())
}

pub(super) fn total_staked_amount(snapshot: &DposSnapshot) -> Result<U256, anyhow::Error> {
    snapshot
        .delegations
        .values()
        .flat_map(|delegations| delegations.values())
        .try_fold(U256::zero(), |total, delegation| {
            total
                .checked_add(delegation.as_u256())
                .ok_or_else(|| anyhow::anyhow!("DPoS total delegated principal overflow"))
        })
}

pub(super) fn percent_of(
    value: U256,
    percent: u16,
    label: &'static str,
) -> Result<U256, anyhow::Error> {
    Ok(value
        .checked_mul(U256::from(percent))
        .ok_or_else(|| anyhow::anyhow!("{label} percentage multiplication overflow"))?
        / U256::from(100u64))
}

pub(super) fn percent_of_max_commission(
    value: U256,
    commission: u16,
) -> Result<U256, anyhow::Error> {
    Ok(value
        .checked_mul(U256::from(commission))
        .ok_or_else(|| anyhow::anyhow!("validator commission multiplication overflow"))?
        / U256::from(10_000u64))
}

/// Sums executed transaction fees for legacy pre-Magnolia PBFT rewards.
///
/// The input preserves each transaction hash alongside its gas fee so the same
/// execution facts can also feed post-Magnolia DAG-author commission planning.
/// This helper ignores the hashes, returns zero for empty blocks, and reports
/// overflow as a consensus execution error.
pub(super) fn total_transaction_fees(
    transaction_fees: &[([u8; 32], DposTokenAmount)],
) -> Result<DposTokenAmount, anyhow::Error> {
    transaction_fees
        .iter()
        .try_fold(DposTokenAmount::zero(), |total, (_, fee)| {
            total
                .checked_add(*fee)
                .ok_or_else(|| anyhow::anyhow!("transaction fee total overflow"))
        })
}
