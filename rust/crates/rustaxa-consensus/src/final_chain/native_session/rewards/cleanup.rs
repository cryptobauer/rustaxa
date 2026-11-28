//! Slashing list cleanup at the end of the reward lifecycle.

use super::*;

impl FinalChainNativeSession<'_> {
    /// Serializes the legacy slashing list cleanup after DPoS EndBlock writes.
    ///
    /// Go reads a previously committed nonempty list in stored order, retains
    /// entries whose jail block is strictly greater than the current block, and
    /// puts the resulting RLP list when its process-local scheduler runs.
    /// Per-validator jail-block rows are authenticated and remain untouched,
    /// including rows for validators removed from the list. An empty input list
    /// returns without a raw write. An all-future list is rejected because the
    /// authenticated state does not contain the scheduler needed to decide
    /// whether Go rewrites or skips it. A Cacti jail duration below Magnolia is
    /// also rejected: Go never lowers a previously cached Magnolia expiry when
    /// a later Cacti transaction overwrites a jail row with an earlier block.
    pub(super) fn serialize_slashing_cleanup(
        &self,
        snapshot: &mut DposSnapshot,
        trace: &mut FinalChainNativeRawTrace<'_>,
    ) -> std::result::Result<
        (bool, Option<FinalChainPreparedRewardSchedulerSuccessor>),
        FinalChainNativeSessionError,
    > {
        let parent = self
            .pending_period
            .as_u64()
            .checked_sub(1)
            .ok_or(FinalChainNativeSessionError::PeriodMismatch)?;
        let batched_parent = self
            .final_chain
            .reward_cleanup_visible_snapshot(parent.into(), snapshot, self.reward_scheduler_basis)
            .map_err(|error| FinalChainNativeSessionError::Domain(error.to_string()))?;
        let visible = batched_parent.as_ref().unwrap_or(snapshot);
        let scheduled = self.reward_scheduler_basis.map(|basis| {
            basis.plan_cleanup(
                &visible.slashing_jailed_validators,
                &visible.slashing_jail_blocks,
            )
        });
        #[cfg(feature = "synthetic-fixtures")]
        if self.pending_period.as_u64() == 5 && cleanup_diagnostic::is_active() {
            let states = [
                ("snapshot", &*snapshot),
                ("visible", visible),
                ("eligibility", &self.eligibility_state),
                ("session", &self.dpos_state),
            ];
            if states.iter().any(|(_, state)| {
                state.slashing_jailed_validators.len() > 64 || state.slashing_jail_blocks.len() > 64
            }) || scheduled
                .as_ref()
                .is_some_and(|plan| plan.retained_validators.len() > 64)
            {
                cleanup_diagnostic::overflow();
            } else {
                cleanup_diagnostic::record(format_args!(
                    "decision pending={:?} parent={} request={:?} origin={:?} eligibility_period={:?} visible_batched={}",
                    self.pending_period,
                    parent,
                    self.request_id,
                    self.origin,
                    self.eligibility_period,
                    batched_parent.is_some()
                ));
                cleanup_diagnostic::record(format_args!(
                    "scheduler basis={:?}",
                    self.reward_scheduler_basis
                ));
                match &scheduled {
                    Some(plan) => {
                        cleanup_diagnostic::record(format_args!(
                            "plan present=true ran={} retained_count={} successor={:?}",
                            plan.ran,
                            plan.retained_validators.len(),
                            plan.successor
                        ));
                        for (index, address) in plan.retained_validators.iter().enumerate() {
                            cleanup_diagnostic::record(format_args!(
                                "retained index={} address={:?}",
                                index, address
                            ));
                        }
                    }
                    None => cleanup_diagnostic::record(format_args!("plan present=false")),
                }
                for (role, state) in states {
                    cleanup_diagnostic::record(format_args!(
                        "state_counts role={} list={} blocks={}",
                        role,
                        state.slashing_jailed_validators.len(),
                        state.slashing_jail_blocks.len()
                    ));
                    for (index, address) in state.slashing_jailed_validators.iter().enumerate() {
                        cleanup_diagnostic::record(format_args!(
                            "state_list role={} index={} address={:?}",
                            role, index, address
                        ));
                    }
                    for (address, block) in &state.slashing_jail_blocks {
                        cleanup_diagnostic::record(format_args!(
                            "state_block role={} address={:?} block={}",
                            role, address, block
                        ));
                    }
                }
            }
        }
        if let Some(plan) = &scheduled {
            if !plan.ran {
                return Ok((false, Some(plan.successor)));
            }
        } else {
            if snapshot.slashing_jailed_validators.is_empty() {
                return Ok((false, None));
            }
            // Without a FinalChain-issued process-local basis, fixed or
            // nondecreasing jail duration plus an expiring member is the only
            // state-derived subset whose scheduler decision is determined.
            if self.final_chain.cacti_active(self.pending_period)
                && self.final_chain.rewards_config.cacti_jail_time
                    < self.final_chain.rewards_config.magnolia_jail_time
            {
                return Err(FinalChainNativeSessionError::RewardsScopeUnsupported);
            }
        }
        let key = ConcreteStorageKey(slashing_jailed_validators_key());
        let before = encode_slashing_jailed_list(snapshot);
        let actual = trace.current(SLASHING_CONTRACT_ADDRESS, key);
        #[cfg(feature = "synthetic-fixtures")]
        if self.pending_period.as_u64() == 5 {
            if before.len() > 1024
                || matches!(&actual, Ok(ConcreteRead::Present(value)) if value.len() > 1024)
            {
                cleanup_diagnostic::overflow();
            } else {
                cleanup_diagnostic::record(format_args!(
                    "compare pending={:?} address={:?} key={:?} expected={:?} actual={:?} trace_cache=UNKNOWN authority=UNKNOWN",
                    self.pending_period, SLASHING_CONTRACT_ADDRESS, key, before, actual
                ));
            }
        }
        let actual = actual?;
        if batched_parent.is_none()
            && matches!(actual, ConcreteRead::Absent)
            && scheduled.is_some()
            && !trace.account(SLASHING_CONTRACT_ADDRESS)?.exists
        {
            let basis = self
                .reward_scheduler_basis
                .expect("scheduled cleanup has a basis");
            let empty = basis.plan_cleanup(&[], &Default::default());
            debug_assert!(!empty.ran);
            #[cfg(feature = "synthetic-fixtures")]
            if cleanup_diagnostic::is_active() {
                cleanup_diagnostic::record(format_args!(
                    "cleanup_final ran=false authority=account_absent successor={:?}",
                    empty.successor
                ));
            }
            return Ok((false, Some(empty.successor)));
        }
        let validation = validate_raw_value(&actual, &before, "slashing jailed validators");
        #[cfg(feature = "synthetic-fixtures")]
        if self.pending_period.as_u64() == 5 {
            cleanup_diagnostic::record(format_args!("validation result={:?}", validation));
        }
        validation?;
        let mut expires = false;
        for validator in &snapshot.slashing_jailed_validators {
            let jail_key = ConcreteStorageKey(concrete_storage_key(&[&[0], validator]));
            let jail_block = snapshot.slashing_jail_blocks.get(validator).copied();
            let expected = jail_block.map(concrete_rlp_u64).unwrap_or_default();
            validate_raw_value(
                &trace.expectation(SLASHING_CONTRACT_ADDRESS, jail_key)?,
                &expected,
                "slashing validator jail block",
            )?;
            expires |= jail_block
                .map(|block| block <= self.pending_period.as_u64())
                .unwrap_or(true);
        }
        if scheduled.is_none() && !expires {
            return Err(FinalChainNativeSessionError::RewardsScopeUnsupported);
        }
        if let Some(plan) = &scheduled {
            snapshot.slashing_jailed_validators = plan.retained_validators.clone();
        } else {
            cleanup_slashing_jailed_validators(snapshot, self.pending_period);
        }
        trace.put(
            SLASHING_CONTRACT_ADDRESS,
            key,
            encode_slashing_jailed_list(snapshot),
        )?;
        Ok((true, scheduled.map(|plan| plan.successor)))
    }

    /// Rejects newly staged slashing rows until their same-period Go visibility
    /// boundary has a dedicated native-session representation.
    pub(super) fn validate_committed_slashing_cleanup_scope(
        &self,
    ) -> std::result::Result<(), FinalChainNativeSessionError> {
        let parent = self
            .pending_period
            .checked_sub_distance(1)
            .ok_or(FinalChainNativeSessionError::RewardsScopeUnsupported)?;
        let live_committed;
        let committed = match &self.captured_rewards_parent {
            Some(committed) => committed.as_ref(),
            None => {
                live_committed = self
                    .final_chain
                    .dpos_snapshot_at_finalized_block(parent)
                    .map_err(|error| FinalChainNativeSessionError::Domain(error.to_string()))?;
                &live_committed
            }
        };
        if let Some(verified) = &self.verified_slashing {
            return if verified.matches(&self.dpos_state) {
                Ok(())
            } else {
                Err(FinalChainNativeSessionError::RewardsScopeUnsupported)
            };
        }
        if self.dpos_state.slashing_jail_blocks != committed.slashing_jail_blocks
            || self.dpos_state.slashing_jailed_validators != committed.slashing_jailed_validators
            || self.dpos_state.slashing_double_voting_proofs
                != committed.slashing_double_voting_proofs
        {
            return Err(FinalChainNativeSessionError::RewardsScopeUnsupported);
        }
        Ok(())
    }
}
pub(super) fn slashing_jailed_validators_key() -> [u8; 32] {
    let mut key = [0_u8; 32];
    key[31] = 2;
    key
}

pub(super) fn encode_slashing_jailed_list(snapshot: &DposSnapshot) -> Vec<u8> {
    let mut list = rlp::RlpStream::new_list(snapshot.slashing_jailed_validators.len());
    for validator in &snapshot.slashing_jailed_validators {
        list.append(&validator.as_slice());
    }
    list.out().to_vec()
}

impl FinalChain {
    pub(in crate::final_chain) fn reward_cleanup_visible_snapshot(
        &self,
        parent: FinalChainBlockNumber,
        current: &DposSnapshot,
        basis: Option<reward_scheduler::FinalChainRewardSchedulerBasis>,
    ) -> Result<Option<DposSnapshot>, anyhow::Error> {
        #[cfg(feature = "synthetic-fixtures")]
        if self.synthetic_batched_lifecycle {
            // The authenticated process-local timer makes this a no-read
            // path. Keep transaction changes; publication still binds the
            // unchanged successor to the admitted generation.
            if basis
                .is_some_and(reward_scheduler::FinalChainRewardSchedulerBasis::skips_before_current)
            {
                return Ok(None);
            }
            let committed = self.dpos_snapshot_at_finalized_block(parent)?;
            let changed = current.slashing_jail_blocks != committed.slashing_jail_blocks
                || current.slashing_jailed_validators != committed.slashing_jailed_validators;
            anyhow::ensure!(
                !changed || committed.slashing_jailed_validators.is_empty(),
                "SYNTHETIC_BATCHED_EXISTING_JAIL_LIST_CHANGE_UNQUALIFIED"
            );
            return Ok(Some(committed));
        }
        let _ = (parent, current, basis);
        Ok(None)
    }
}
