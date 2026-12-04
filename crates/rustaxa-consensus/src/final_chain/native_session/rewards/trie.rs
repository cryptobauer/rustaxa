//! Apply rewards and deferred DPoS state changes to authenticated native slots.

mod end_block;

use super::*;

pub(in crate::final_chain::native_session) fn finish_trie_rewards(
    owner: &FinalChain,
    request_id: [u8; 32],
    period: FinalChainBlockNumber,
    basis: reward_scheduler::FinalChainRewardSchedulerBasis,
    plan: &FinalChainPreparedExternalEvmRewardsStatsPlan,
    state: &dyn FinalChainNativeStateRead,
    delta: &TrieStakeDelta,
) -> Result<FinalChainFinishedNativeRewards, FinalChainNativeSessionError> {
    if plan.request_id != request_id || plan.period != period {
        return Err(FinalChainNativeSessionError::RewardsPlanMismatch);
    }
    owner
        .validate_external_evm_rewards_stats_plan(plan)
        .map_err(custody::map_kernel_error)?;
    validate_cached_source_period_fee_exclusion(owner.rewards_config.magnolia_period, plan)?;
    let stats = decode_rewards_block_distributions(&plan.distribution_stats)
        .map_err(custody::map_kernel_error)?;
    validate_source_period_fee_exclusion(owner.rewards_config.magnolia_period, &stats)?;
    if plan.storage_update.cache_current_period != stats.is_empty() {
        return Err(FinalChainNativeSessionError::RewardsPlanMismatch);
    }
    let mut trace = FinalChainNativeRawTrace::new(state);
    let totals = end_block::Totals::read(&mut trace, delta)?;
    let mut accounts = StagedDposAccountPort::from_state(state);
    let mut minted = DposTokenAmount::zero();
    let mut boundaries = Vec::new();
    let enabled = owner.rewards_config.yield_percentage != 0;
    for (ordinal, source) in stats.iter().enumerate() {
        let raw_start = trace.mutation_count();
        let ordinary_start = accounts.mutation_count();
        if enabled {
            let reward = distribute(
                owner,
                period,
                source,
                totals.delegated,
                &mut trace,
                &mut accounts,
            )?;
            minted = minted
                .checked_add(reward)
                .ok_or_else(|| domain("total minted reward overflow"))?;
        }
        boundaries.push(FinalChainNativeRewardsBoundary {
            phase: FinalChainNativeRewardsPhase::Distribution {
                source_period: source.period,
                ordinal,
                executed: enabled,
            },
            raw_start,
            raw_end: trace.mutation_count(),
            ordinary_start,
            ordinary_end: accounts.mutation_count(),
        });
    }
    let start = trace.mutation_count();
    totals.commit(&mut trace, delta)?;
    end_block::correct_redelegations(owner, period, &mut trace)?;
    finish(basis, trace, accounts, minted, boundaries, start)
}

fn key(suffix: u8) -> ConcreteStorageKey {
    ConcreteStorageKey(concrete_storage_key(&[&[suffix]]))
}

fn distribute(
    owner: &FinalChain,
    period: FinalChainBlockNumber,
    source: &RewardsBlockDistribution,
    delegated: U256,
    trace: &mut FinalChainNativeRawTrace<'_>,
    accounts: &mut StagedDposAccountPort,
) -> Result<DposTokenAmount, FinalChainNativeSessionError> {
    if !owner.aspen_part_two_active(period) {
        let reward = owner
            .fixed_yield_reward_on(delegated)
            .map_err(custody::map_kernel_error)?;
        let minted = distribution::distribute(
            &owner.rewards_config,
            source,
            reward,
            RewardValidators::Trie,
            trace,
            accounts,
        )?;
        if period >= owner.rewards_config.aspen_part_one_period {
            let prior = end_block::amount(trace, 6)?;
            let next = prior
                .checked_add(minted.as_u256())
                .ok_or_else(|| domain("Aspen minted-token counter overflow"))?;
            trace.put(DPOS_CONTRACT_ADDRESS, key(6), concrete_u256_bytes(next))?;
        }
        return Ok(minted);
    }
    let supply = match trace.current(DPOS_CONTRACT_ADDRESS, key(7))? {
        ConcreteRead::Present(bytes) if !bytes.is_empty() && bytes.len() <= 32 && bytes[0] != 0 => {
            DposTokenAmount::from(U256::from_big_endian(&bytes))
        }
        ConcreteRead::Present(_) => {
            return Err(raw_integrity(
                "Aspen total supply",
                "invalid supply encoding",
            ));
        }
        ConcreteRead::Absent | ConcreteRead::Tombstone => {
            let supply = FinalChain::initial_supply_with_minted(
                &owner.rewards_config,
                end_block::amount(trace, 6)?.into(),
            )
            .map_err(custody::map_kernel_error)?;
            trace.put(
                DPOS_CONTRACT_ADDRESS,
                key(7),
                concrete_u256_bytes(supply.as_u256()),
            )?;
            trace.put(DPOS_CONTRACT_ADDRESS, key(6), Vec::new())?;
            supply
        }
    };
    let current_yield = owner
        .aspen_current_yield(supply)
        .map_err(custody::map_kernel_error)?;
    let block_reward = owner
        .aspen_dynamic_block_reward(period, source, delegated, current_yield)
        .map_err(custody::map_kernel_error)?;
    trace.put(
        DPOS_CONTRACT_ADDRESS,
        key(8),
        concrete_rlp_u64(current_yield.as_u64()),
    )?;
    let minted = distribution::distribute(
        &owner.rewards_config,
        source,
        block_reward,
        RewardValidators::Trie,
        trace,
        accounts,
    )?;
    let next = supply
        .checked_add(minted)
        .ok_or_else(|| domain("Aspen total supply overflow"))?;
    if next.as_u256() > owner.rewards_config.aspen_max_supply.as_u256() {
        return Err(domain("Aspen total supply exceeds maximum supply"));
    }
    trace.put(
        DPOS_CONTRACT_ADDRESS,
        key(7),
        concrete_u256_bytes(next.as_u256()),
    )?;
    Ok(minted)
}

fn finish(
    basis: reward_scheduler::FinalChainRewardSchedulerBasis,
    mut trace: FinalChainNativeRawTrace<'_>,
    accounts: StagedDposAccountPort,
    total_reward: DposTokenAmount,
    mut boundaries: Vec<FinalChainNativeRewardsBoundary>,
    deferred_start: usize,
) -> Result<FinalChainFinishedNativeRewards, FinalChainNativeSessionError> {
    let ordinary = accounts.mutation_count();
    let raw = trace.mutation_count();
    boundaries.push(FinalChainNativeRewardsBoundary {
        phase: FinalChainNativeRewardsPhase::DeferredEndBlock,
        raw_start: deferred_start,
        raw_end: raw,
        ordinary_start: ordinary,
        ordinary_end: ordinary,
    });
    let successor = cleanup::stage_trie_cleanup(basis, &mut trace)?;
    boundaries.push(FinalChainNativeRewardsBoundary {
        phase: FinalChainNativeRewardsPhase::SlashingCleanup,
        raw_start: raw,
        raw_end: trace.mutation_count(),
        ordinary_start: ordinary,
        ordinary_end: ordinary,
    });
    Ok(FinalChainFinishedNativeRewards {
        boundaries,
        total_reward,
        account_mutations: accounts.into_mutations(),
        raw_mutations: trace.finish(),
        dpos_snapshot: None,
        scheduler_successor: Some(successor),
    })
}

#[cfg(test)]
pub(super) fn trie_end_block(
    basis: reward_scheduler::FinalChainRewardSchedulerBasis,
    state: &dyn FinalChainNativeStateRead,
) -> Result<FinalChainFinishedNativeRewards, FinalChainNativeSessionError> {
    let mut trace = FinalChainNativeRawTrace::new(state);
    end_block::Totals::read(&mut trace, &Default::default())?;
    finish(
        basis,
        trace,
        StagedDposAccountPort::from_state(state),
        DposTokenAmount::zero(),
        Vec::new(),
        0,
    )
}
