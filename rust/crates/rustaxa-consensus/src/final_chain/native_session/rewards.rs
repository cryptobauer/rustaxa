//! Terminal staged rewards and end-block execution for the mixed-period profile.
//!
//! The adapter covers disabled-yield end-block processing and ordered
//! fixed-yield and Aspen-part-two distributions with any number of live
//! validators. It reuses FinalChain's reward planner as
//! semantic authority, reconstructs the pinned Go helper's intermediate write
//! order, and checks that reconstruction reaches the planner's complete DPoS
//! result. Go iterates each distribution's validator map in runtime map order,
//! while Rust chooses decoded address order as one valid execution order.
//! Per-validator reward rows are disjoint, non-negative account additions and
//! minted totals commute, and yield/supply writes surround the whole map loop;
//! the final logical state and root are therefore order-independent even though
//! intermediate raw and account mutations are not canonical. End-block
//! processing also rewrites a previously committed slashing jailed list when
//! at least one member expires, after the DPoS deferred rows and with every
//! source jail-block row authenticated. Scheduler-bound sessions reproduce
//! all-future skips and decreasing jail-duration behavior from the private live
//! timer. Standalone sessions retain the narrower authenticated-state guards.
//! Ordinary custody effects remain full-width and raw effects retain repeated
//! writes to the same validator-rewards row.

use super::account::{DposAccountPort, StagedDposAccountPort};
use super::raw::FinalChainNativeRawTrace;
use super::*;
use crate::native_projection_context::{
    FinalChainNativeRewardsBoundary, FinalChainNativeRewardsPhase,
};

/// Complete output of one bound session's terminal rewards/end-block phase.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FinalChainNativeRewardsOutcome {
    /// Actual terminal phase boundaries, in execution order.
    pub boundaries: Vec<FinalChainNativeRewardsBoundary>,
    /// Minted reward encoded into the FinalChain block header.
    pub total_reward: DposTokenAmount,
    /// Ordered ordinary custody effects for the execution journal.
    pub account_mutations: Vec<FinalChainNativeOrdinaryMutation>,
    /// Ordered raw rewards and deferred end-block operations.
    pub raw_mutations: Vec<FinalChainNativeRawMutation>,
    /// Complete unpublished semantic state used by independent consensus replay.
    pub(in crate::final_chain) dpos_snapshot: DposSnapshot,
    /// Process-local cleanup timer derived from the FinalChain-issued basis.
    /// It remains absent for standalone sessions and cannot publish by itself.
    pub(in crate::final_chain) scheduler_successor:
        Option<FinalChainPreparedRewardSchedulerSuccessor>,
}

mod cleanup;
mod distribution;
mod supply;

#[cfg(test)]
use cleanup::{encode_slashing_jailed_list, slashing_jailed_validators_key};

impl FinalChainNativeSession<'_> {
    /// Finishes one bound session through rewards and deferred DPoS end-block writes.
    ///
    /// The opaque plan must belong to this exact request and pending period. The
    /// current adapter accepts pre-Magnolia periods only with Complete owned
    /// validator shapes and proven source-period fee exclusion, and accepts
    /// Magnolia reward periods and ordered zero-or-more
    /// distribution rows with any number of validators and previously committed
    /// jailed-validator lists whose membership changes at this period. An
    /// all-future nonempty list, a decreasing Magnolia-to-Cacti jail duration,
    /// any same-period slashing mutation, and redelegation correction at the
    /// exact fix height remain unsupported. The parent snapshot rejects newly
    /// staged slashing, while the scheduler guards avoid guessing Go's
    /// process-local `nextCleanUpBlock`. A zero configured
    /// yield skips distributions exactly as
    /// `StateTransition::DistributeRewards` does, while retaining deferred
    /// end-block and slashing-list writes. Enabled rewards emit validator rows in
    /// Rust address order, one of the Go map loop's valid permutations; callers
    /// must treat intermediate order as noncanonical. Fixed-yield and Aspen
    /// part-two supply transitions are reconstructed. Any state-read, planner,
    /// reconstruction, or raw-integrity error aborts the session and exposes no
    /// result. Successful completion consumes the session phase and cannot be
    /// repeated.
    pub fn finish_rewards(
        &mut self,
        plan: &FinalChainPreparedExternalEvmRewardsStatsPlan,
        state: &dyn FinalChainNativeStateRead,
    ) -> std::result::Result<FinalChainNativeRewardsOutcome, FinalChainNativeSessionError> {
        let result = self
            .synchronize_borrowed_vrf(state)
            .and_then(|()| self.finish_rewards_inner(plan, state));
        #[cfg(feature = "synthetic-fixtures")]
        if self.pending_period.as_u64() == 5 {
            cleanup_diagnostic::record(format_args!(
                "finish_before pending={:?} outcome={} aborted={} finished={}",
                self.pending_period,
                if result.is_ok() { "OK" } else { "ERROR" },
                self.aborted,
                self.finished_rewards
            ));
        }
        let returned = match result {
            Ok(outcome) => {
                self.finished_rewards = true;
                self.dpos_state = outcome.dpos_snapshot.clone();
                Ok(outcome)
            }
            Err(
                error @ (FinalChainNativeSessionError::UnboundRewards
                | FinalChainNativeSessionError::RewardsPlanMismatch
                | FinalChainNativeSessionError::RewardsAlreadyFinished
                | FinalChainNativeSessionError::RewardsScopeUnsupported
                | FinalChainNativeSessionError::QuoteOutstanding),
            ) => Err(error),
            Err(error) => {
                self.aborted = true;
                Err(error)
            }
        };
        #[cfg(feature = "synthetic-fixtures")]
        if self.pending_period.as_u64() == 5 {
            cleanup_diagnostic::record(format_args!(
                "finish_after pending={:?} outcome={} aborted={} finished={} publication=NOT_OBSERVED",
                self.pending_period,
                if returned.is_ok() { "OK" } else { "ERROR" },
                self.aborted,
                self.finished_rewards
            ));
        }
        returned
    }

    fn finish_rewards_inner(
        &self,
        plan: &FinalChainPreparedExternalEvmRewardsStatsPlan,
        state: &dyn FinalChainNativeStateRead,
    ) -> std::result::Result<FinalChainNativeRewardsOutcome, FinalChainNativeSessionError> {
        if self.aborted {
            return Err(FinalChainNativeSessionError::Aborted);
        }
        if self.finished_rewards {
            return Err(FinalChainNativeSessionError::RewardsAlreadyFinished);
        }
        if self.prepared.is_some() {
            return Err(FinalChainNativeSessionError::QuoteOutstanding);
        }
        let Some(request_id) = self.request_id else {
            return Err(FinalChainNativeSessionError::UnboundRewards);
        };
        if plan.request_id != request_id || plan.period != self.pending_period {
            return Err(FinalChainNativeSessionError::RewardsPlanMismatch);
        }
        self.final_chain
            .validate_external_evm_rewards_stats_plan(plan)
            .map_err(|error| FinalChainNativeSessionError::Domain(error.to_string()))?;

        if (self
            .final_chain
            .pre_magnolia_fee_reward_period(self.pending_period)
            && !self.dpos_state.has_complete_validator_shapes())
            || self.pending_period == self.final_chain.rewards_config.fix_redelegate_block_num
        {
            return Err(FinalChainNativeSessionError::RewardsScopeUnsupported);
        }
        self.validate_committed_slashing_cleanup_scope()?;
        let distributions = decode_rewards_block_distributions(&plan.distribution_stats)
            .map_err(|error| FinalChainNativeSessionError::Domain(error.to_string()))?;
        // decode_rewards_block_distributions carries each source period from
        // the authenticated opaque plan, not the current payout coordinate.
        validate_source_period_fee_exclusion(
            self.final_chain.rewards_config.magnolia_period,
            &distributions,
        )?;
        validate_cached_source_period_fee_exclusion(
            self.final_chain.rewards_config.magnolia_period,
            plan,
        )?;
        let rewards_enabled = self.final_chain.rewards_config.yield_percentage != 0;

        let mut trace = FinalChainNativeRawTrace::new(state);
        trace.reward_phase(0, self.pending_period.as_u64(), 0, true);
        self.validate_deferred_origins(&mut trace)?;
        let mut next = self.dpos_state.clone();
        let mut accounts = if !rewards_enabled || distributions.is_empty() {
            StagedDposAccountPort::from_state(state)
        } else {
            StagedDposAccountPort::new([(
                DPOS_CONTRACT_ADDRESS,
                state.account(DPOS_CONTRACT_ADDRESS)?,
            )])
            .map_err(|error| FinalChainNativeSessionError::Domain(error.to_string()))?
            .with_observer(state)
        };

        trace.reward_phase(0, self.pending_period.as_u64(), 0, false);
        let planned = self
            .final_chain
            .plan_minted_rewards(self.pending_period, &distributions, &self.dpos_state)
            .map_err(|error| FinalChainNativeSessionError::Domain(error.to_string()))?;
        if trace.mutation_count() != 0 || accounts.mutation_count() != 0 {
            return Err(domain("reward preparation emitted mutations"));
        }
        let mut boundaries = Vec::new();
        let reconstruction = if rewards_enabled {
            self.reconstruct_rewards(
                &distributions,
                &mut next,
                &mut trace,
                &mut accounts,
                &mut boundaries,
            )?
        } else {
            let sources = distributions
                .iter()
                .map(|stats| stats.period)
                .collect::<Vec<_>>();
            state.observe_stage(FinalChainNativeStageEvent::RewardDisabled {
                period: self.pending_period.as_u64(),
                sources: &sources,
            });
            for (ordinal, stats) in distributions.iter().enumerate() {
                boundaries.push(FinalChainNativeRewardsBoundary {
                    phase: FinalChainNativeRewardsPhase::Distribution {
                        source_period: stats.period,
                        ordinal,
                        executed: false,
                    },
                    raw_start: trace.mutation_count(),
                    raw_end: trace.mutation_count(),
                    ordinary_start: accounts.mutation_count(),
                    ordinary_end: accounts.mutation_count(),
                });
            }
            DposTokenAmount::zero()
        };
        if reconstruction != planned.total_minted_reward {
            return Err(FinalChainNativeSessionError::Domain(
                "selected reward reconstruction disagrees with FinalChain minted total".to_owned(),
            ));
        }

        if next.aspen_supply_state != planned.supply_after {
            return Err(FinalChainNativeSessionError::Domain(
                "selected reward supply reconstruction disagrees with FinalChain planner"
                    .to_owned(),
            ));
        }
        let raw_start = trace.mutation_count();
        let ordinary_start = accounts.mutation_count();
        trace.reward_phase(2, self.pending_period.as_u64(), 0, true);
        self.serialize_deferred_end_block(&next, &mut trace)?;
        trace.reward_phase(2, self.pending_period.as_u64(), 0, false);
        boundaries.push(FinalChainNativeRewardsBoundary {
            phase: FinalChainNativeRewardsPhase::DeferredEndBlock,
            raw_start,
            raw_end: trace.mutation_count(),
            ordinary_start,
            ordinary_end: accounts.mutation_count(),
        });
        let raw_start = trace.mutation_count();
        let ordinary_start = accounts.mutation_count();
        trace.reward_phase(3, self.pending_period.as_u64(), 0, true);
        let (cleanup_ran, scheduler_successor) =
            self.serialize_slashing_cleanup(&mut next, &mut trace)?;
        trace.reward_phase(3, self.pending_period.as_u64(), 0, false);
        boundaries.push(FinalChainNativeRewardsBoundary {
            phase: FinalChainNativeRewardsPhase::SlashingCleanup,
            raw_start,
            raw_end: trace.mutation_count(),
            ordinary_start,
            ordinary_end: accounts.mutation_count(),
        });

        let mut expected = self.dpos_state.clone();
        let mut expected_rewards = planned.dpos_rewards;
        let mut fees = if rewards_enabled {
            fee_rewards_from_distribution_stats(&distributions)
                .map_err(|error| FinalChainNativeSessionError::Domain(error.to_string()))?
        } else {
            BTreeMap::new()
        };
        retain_existing_validator_fee_rewards(&mut fees, &expected);
        merge_reward_map(&mut expected_rewards.commission_rewards, &fees)
            .map_err(|error| FinalChainNativeSessionError::Domain(error.to_string()))?;
        self.final_chain
            .apply_dpos_reward_deltas(&mut expected, expected_rewards, planned.supply_after)
            .map_err(|error| FinalChainNativeSessionError::Domain(error.to_string()))?;
        if cleanup_ran {
            cleanup_slashing_jailed_validators(&mut expected, self.pending_period);
        }
        if next != expected {
            return Err(FinalChainNativeSessionError::Domain(
                "selected reward write reconstruction disagrees with FinalChain semantic kernel"
                    .to_owned(),
            ));
        }

        Ok(FinalChainNativeRewardsOutcome {
            boundaries,
            total_reward: reconstruction,
            account_mutations: accounts.into_mutations(),
            raw_mutations: trace.finish(),
            dpos_snapshot: next,
            scheduler_successor,
        })
    }
}

fn add_reward_pool(
    pools: &mut DposRewardPools,
    validator: [u8; 20],
    amount: U256,
) -> std::result::Result<(), FinalChainNativeSessionError> {
    let current = pools
        .get(&validator)
        .map(StoredDposTokenAmount::as_u256)
        .unwrap_or_default();
    pools.insert(
        validator,
        StoredDposTokenAmount::canonical_u256_after_mutation(
            current
                .checked_add(amount)
                .ok_or_else(|| domain("selected validator reward pool overflow"))?,
        ),
    );
    Ok(())
}

fn encode_reward_row(snapshot: &DposSnapshot, validator: [u8; 20]) -> Vec<u8> {
    let mut row = rlp::RlpStream::new_list(2);
    row.append(
        &snapshot
            .delegator_rewards
            .get(&validator)
            .map(StoredDposTokenAmount::as_u256)
            .unwrap_or_default(),
    );
    row.append(
        &snapshot
            .commission_rewards
            .get(&validator)
            .map(StoredDposTokenAmount::as_u256)
            .unwrap_or_default(),
    );
    row.out().to_vec()
}

fn validate_raw_value(
    observed: &ConcreteRead<Vec<u8>>,
    expected: &[u8],
    label: &str,
) -> std::result::Result<(), FinalChainNativeSessionError> {
    let matches = match observed {
        ConcreteRead::Present(value) => value == expected,
        ConcreteRead::Absent | ConcreteRead::Tombstone => expected.is_empty(),
    };
    if !matches {
        return Err(FinalChainNativeSessionError::RawIntegrity(format!(
            "{label} raw/domain facts disagree"
        )));
    }
    Ok(())
}

fn domain(message: &'static str) -> FinalChainNativeSessionError {
    FinalChainNativeSessionError::Domain(message.to_owned())
}

fn validate_cached_source_period_fee_exclusion(
    magnolia: FinalChainBlockNumber,
    plan: &FinalChainPreparedExternalEvmRewardsStatsPlan,
) -> std::result::Result<(), FinalChainNativeSessionError> {
    if plan.storage_update.cache_current_period {
        if plan.storage_update.current_period != plan.period
            || plan.storage_update.current_block_stats_rlp.is_empty()
        {
            return Err(FinalChainNativeSessionError::RewardsPlanMismatch);
        }
        let source = RewardsStatsPeriodRlp {
            period: plan.storage_update.current_period.as_u64(),
            data: plan.storage_update.current_block_stats_rlp.clone(),
        };
        let decoded = decode_rewards_block_distributions(&[source])
            .map_err(|error| FinalChainNativeSessionError::Domain(error.to_string()))?;
        validate_source_period_fee_exclusion(magnolia, &decoded)?;
    }
    Ok(())
}

fn validate_source_period_fee_exclusion(
    magnolia: FinalChainBlockNumber,
    distributions: &[RewardsBlockDistribution],
) -> std::result::Result<(), FinalChainNativeSessionError> {
    for source in distributions {
        if source.period < magnolia.as_u64()
            && source
                .validators_stats
                .values()
                .any(|validator| !validator.fees_rewards.is_zero())
        {
            return Err(FinalChainNativeSessionError::Domain(
                "pre-Magnolia source statistics contain unexplained native fee rewards".into(),
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
