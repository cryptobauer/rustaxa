//! Checks root-bound EVM replay, applies rewards, and encodes the projected state.

use super::*;

impl FinalChain {
    /// Independently replays a root-bound StateAPI projection into native
    /// DPoS/slashing state and an exact account snapshot.
    ///
    /// Every invocation is replayed in concrete sequence. An optional bound
    /// context retains exact current-frame reads and ordered native effects,
    /// including raw writes surviving an enclosing ordinary-frame revert.
    /// Surviving transaction account projections and terminal reward reads are
    /// checked separately before the resulting candidate state can publish.
    /// Without a context, the existing transaction-boundary replay is retained.
    pub(crate) fn external_evm_concrete_projection(
        &self,
        identity: FinalChainProjectionIdentity,
        transactions: &[FinalChainEvmTransactionInput],
        projection: &FinalChainConcreteStateProjection,
        rewards_plan: &FinalChainPreparedExternalEvmRewardsStatsPlan,
        reported_total_reward: &[u8],
        native: (
            Option<&crate::native_projection_context::FinalChainNativeProjectionContext>,
            Option<&std::rc::Rc<crate::native_session::frozen_eligibility::FrozenEligibility>>,
        ),
    ) -> Result<(Vec<u8>, Vec<u8>, FinalChainPreparedRewardSchedulerSuccessor), anyhow::Error> {
        self.external_evm_concrete_projection_with_basis(
            identity,
            transactions,
            projection,
            rewards_plan,
            reported_total_reward,
            native,
            None,
        )
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "The projection uses the historical basis and the verified execution output."
    )]
    pub(crate) fn external_evm_concrete_projection_with_basis(
        &self,
        identity: FinalChainProjectionIdentity,
        transactions: &[FinalChainEvmTransactionInput],
        projection: &FinalChainConcreteStateProjection,
        rewards_plan: &FinalChainPreparedExternalEvmRewardsStatsPlan,
        reported_total_reward: &[u8],
        native: (
            Option<&crate::native_projection_context::FinalChainNativeProjectionContext>,
            Option<&std::rc::Rc<crate::native_session::frozen_eligibility::FrozenEligibility>>,
        ),
        detached_basis: Option<reward_scheduler::FinalChainRewardSchedulerBasis>,
    ) -> Result<(Vec<u8>, Vec<u8>, FinalChainPreparedRewardSchedulerSuccessor), anyhow::Error> {
        let (native_context, delayed_view) = native;
        let FinalChainProjectionIdentity {
            request_id,
            state_api_epoch,
            block_number,
            ..
        } = identity;

        anyhow::ensure!(
            projection.transaction_effects.len() == transactions.len(),
            "FINAL_CHAIN_CONCRETE_TRANSACTION_EFFECT_COUNT_MISMATCH"
        );
        let head = self.last_block_number_typed()?;
        let scheduler_basis = match detached_basis {
            Some(basis) => basis,
            None => self.reward_scheduler_basis(request_id, state_api_epoch, block_number, head)?,
        };
        let mut native_replay = native_context
            .map(|context| {
                self.begin_native_session_bound_with_scheduler_basis(
                    context.request_id,
                    block_number,
                    head,
                    scheduler_basis,
                )
            })
            .transpose()?;
        if let Some(view) = delayed_view {
            let context = native_context
                .ok_or_else(|| anyhow::anyhow!("FINAL_CHAIN_DELAYED_VIEW_WITHOUT_CONTEXT"))?;
            view.validate_binding(
                context.request_id,
                state_api_epoch,
                projection.generation,
                head.as_u64(),
                block_number.as_u64(),
            )?;
            native_replay
                .as_mut()
                .expect("context creates native replay")
                .install_pending_delayed_view(std::rc::Rc::clone(view))?;
        }
        let mut accounts = self.current_account_snapshot()?;
        // Go applies these protocol-owned SetCode operations before the first
        // transaction, including blocks with no transactions. Preserve every
        // existing nonce, balance and storage root; GetAccount+SetCode creates
        // a canonical zero account only when the target is absent.
        let dpos_code_empty = accounts
            .get(&DPOS_CONTRACT_ADDRESS)
            .is_none_or(|account| account.code_size == 0);
        for update in self.native_code_updates(block_number, dpos_code_empty) {
            use tiny_keccak::{Hasher, Keccak};
            let mut hash = Keccak::v256();
            hash.update(update.code);
            let mut code_hash = [0; 32];
            hash.finalize(&mut code_hash);
            let account = accounts.entry(update.address).or_insert_with(empty_account);
            account.code_hash = code_hash;
            account.code_size = u64::try_from(update.code.len())?;
        }
        let dpos_snapshot = self.dpos_snapshot_at_finalized_block(head)?;
        let bounded_native_code = if native_context.is_some() {
            let account = accounts
                .get(&DPOS_CONTRACT_ADDRESS)
                .ok_or_else(|| anyhow::anyhow!("FINAL_CHAIN_NATIVE_CONTEXT_ACCOUNT_MISSING"))?;
            anyhow::ensure!(
                account.code_size > 0
                    || (block_number < self.dpos_cornus_period
                        && account.code_size == 0
                        && account.code_hash == [0; 32]
                        && (self.magnolia_active(block_number)
                            || dpos_snapshot.has_complete_validator_shapes())),
                "FINAL_CHAIN_NATIVE_CONTEXT_PREEXISTING_CODE_REQUIRED"
            );
            // Historical DPoS dispatch is registry-owned: the pinned pre-Cornus
            // account can have storage and funds without stored bytecode. Bind
            // its canonical absent-code identity just as strictly as code.
            Some((account.code_hash, account.code_size))
        } else {
            None
        };

        let (mut accounts, mut dpos_snapshot) = self.replay_concrete_transaction_effects(
            &identity,
            head,
            transactions,
            &projection.transaction_effects,
            &mut native_replay,
            native_context,
            delayed_view,
            bounded_native_code,
            accounts,
            dpos_snapshot,
        )?;
        if let Some(context) = native_context {
            validate_native_context_reward_accounts(&accounts, &context.rewards.accounts)?;
        }
        #[cfg(feature = "synthetic-fixtures")]
        let diagnostic_replay_before = if block_number.as_u64() == 5
            && request_id
                == [
                    47, 218, 7, 96, 10, 152, 147, 158, 108, 134, 7, 13, 129, 113, 29, 107, 147,
                    197, 65, 122, 250, 206, 64, 229, 227, 120, 194, 90, 112, 115, 211, 136,
                ] {
            native_replay
                .as_ref()
                .map(|replay| replay.projection_snapshot().clone())
        } else {
            None
        };
        let replayed_rewards = match (native_replay, native_context) {
            (Some(replay), Some(context)) => {
                Some(replay.replay_rewards_context(rewards_plan, &context.rewards)?)
            }
            (None, None) => None,
            _ => anyhow::bail!("FINAL_CHAIN_NATIVE_CONTEXT_SESSION_MISMATCH"),
        };
        let dpos_before_rewards = dpos_snapshot.clone();
        let cleanup_visible =
            self.reward_cleanup_visible_snapshot(head, &dpos_snapshot, Some(scheduler_basis))?;
        let cleanup_plan = plan_bound_cleanup(
            scheduler_basis,
            &dpos_snapshot.slashing_jailed_validators,
            &dpos_snapshot.slashing_jail_blocks,
            cleanup_visible.as_ref().map(|visible| {
                (
                    visible.slashing_jailed_validators.as_slice(),
                    &visible.slashing_jail_blocks,
                )
            }),
            &accounts,
            native_context,
        )?;
        if cleanup_plan.ran {
            dpos_snapshot.slashing_jailed_validators = cleanup_plan.retained_validators.clone();
        }

        let distribution_stats =
            decode_rewards_block_distributions(&rewards_plan.distribution_stats)?;
        let mut fee_rewards = if self.pre_magnolia_fee_reward_period(block_number) {
            BTreeMap::new()
        } else {
            fee_rewards_from_distribution_stats(&distribution_stats)?
        };
        retain_existing_validator_fee_rewards(&mut fee_rewards, &dpos_snapshot);
        let MintedRewardPlan {
            dpos_rewards: mut reward_deltas,
            total_minted_reward,
            supply_after,
        } = self.plan_minted_rewards(block_number, &distribution_stats, &dpos_snapshot)?;
        validate_concrete_total_reward(reported_total_reward, total_minted_reward)?;
        merge_reward_map(&mut reward_deltas.commission_rewards, &fee_rewards)?;
        self.apply_dpos_reward_deltas(&mut dpos_snapshot, reward_deltas, supply_after)?;
        self.apply_redelegate_hardfork_corrections(&mut dpos_snapshot, block_number)?;
        if let Some(replayed) = &replayed_rewards {
            #[cfg(feature = "synthetic-fixtures")]
            if let Some(replay_before) = &diagnostic_replay_before
                && (replayed.dpos_snapshot != dpos_snapshot
                    || replayed.total_reward != total_minted_reward
                    || replayed.scheduler_successor != Some(cleanup_plan.successor))
            {
                reward_mismatch_diagnostic(
                    (replay_before, &dpos_before_rewards),
                    (&replayed.dpos_snapshot, &dpos_snapshot),
                    (
                        replayed.total_reward == total_minted_reward,
                        replayed.scheduler_successor == Some(cleanup_plan.successor),
                    ),
                    (&replayed.total_reward, &total_minted_reward),
                    (&replayed.scheduler_successor, &cleanup_plan),
                    &rewards_plan.distribution_stats,
                    &fee_rewards,
                );
            }
            anyhow::ensure!(
                replayed.dpos_snapshot == dpos_snapshot
                    && replayed.total_reward == total_minted_reward
                    && replayed.scheduler_successor == Some(cleanup_plan.successor),
                "FINAL_CHAIN_NATIVE_REWARDS_CONTEXT_SEMANTIC_MISMATCH"
            );
        }
        if let Some(context) = native_context {
            validate_native_context_final_storage(context, &projection.storage)?;
        }
        validate_concrete_precompile_final_storage(
            &dpos_before_rewards,
            &dpos_snapshot,
            !self.pre_magnolia_fee_reward_period(block_number),
            &projection.storage,
        )?;
        let accounts_before_rewards = accounts.clone();
        self.credit_post_magnolia_dpos_fee_rewards(&mut accounts, &fee_rewards)?;
        self.credit_dpos_contract_minted_rewards(&mut accounts, total_minted_reward)?;
        validate_concrete_native_account_effect(
            &accounts_before_rewards,
            &accounts,
            &projection.accounts,
        )?;
        apply_concrete_account_projection(&mut accounts, &projection.accounts)?;

        Ok((
            encode_dpos_snapshot_rlp(&dpos_snapshot)?,
            encode_account_snapshot_rlp(&accounts),
            cleanup_plan.successor,
        ))
    }
}
