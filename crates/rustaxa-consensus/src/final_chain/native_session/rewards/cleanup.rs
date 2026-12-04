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
        if let Some(basis) = self.reward_scheduler_basis {
            if basis.skips_before_current() || visible.slashing_jailed_validators.is_empty() {
                return Ok((
                    false,
                    Some(basis.plan_cleanup(&[], &Default::default()).successor),
                ));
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
        let actual = trace.current(SLASHING_CONTRACT_ADDRESS, key)?;
        if batched_parent.is_none()
            && matches!(actual, ConcreteRead::Absent)
            && let Some(basis) = self.reward_scheduler_basis
            && !trace.account(SLASHING_CONTRACT_ADDRESS)?.exists
        {
            let empty = basis.plan_cleanup(&[], &Default::default());
            debug_assert!(!empty.ran);
            return Ok((false, Some(empty.successor)));
        }
        validate_raw_value(&actual, &before, "slashing jailed validators")?;
        let ConcreteRead::Present(bytes) = actual else {
            return Err(raw_integrity("slashing jailed validators", "missing list"));
        };
        let jail = JailRows::read(&bytes, trace)?;
        for validator in &jail.validators {
            if jail.blocks.get(validator) != snapshot.slashing_jail_blocks.get(validator) {
                return Err(FinalChainNativeSessionError::RawIntegrity(
                    "slashing validator jail block raw/domain facts disagree".into(),
                ));
            }
        }
        let successor = if let Some(basis) = self.reward_scheduler_basis {
            let plan = basis.plan_cleanup(&jail.validators, &jail.blocks);
            snapshot.slashing_jailed_validators = plan.retained_validators;
            Some(plan.successor)
        } else {
            let retained = jail
                .validators
                .iter()
                .copied()
                .filter(|validator| {
                    jail.blocks.get(validator).copied().unwrap_or_default()
                        > self.pending_period.as_u64()
                })
                .collect::<Vec<_>>();
            if retained.len() == jail.validators.len() {
                return Err(FinalChainNativeSessionError::RewardsScopeUnsupported);
            }
            snapshot.slashing_jailed_validators = retained;
            None
        };
        trace.put(
            SLASHING_CONTRACT_ADDRESS,
            key,
            encode_slashing_jailed_list(snapshot),
        )?;
        Ok((true, successor))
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
/// Slashing cleanup needs only the iterable list and its members' expiry slots.
struct JailRows {
    validators: Vec<[u8; 20]>,
    blocks: BTreeMap<[u8; 20], u64>,
}

impl JailRows {
    fn read(
        bytes: &[u8],
        trace: &mut FinalChainNativeRawTrace<'_>,
    ) -> Result<Self, FinalChainNativeSessionError> {
        let list = exact_rlp(bytes, "slashing jailed validators")?;
        let validators = list
            .as_list::<ethereum_types::H160>()
            .map_err(|error| raw_integrity("slashing jailed validators", error))?
            .into_iter()
            .map(|address| address.0)
            .collect::<Vec<_>>();
        if encode_jailed_validators(&validators) != bytes {
            return Err(raw_integrity(
                "slashing jailed validators",
                "invalid list encoding",
            ));
        }
        let mut blocks = BTreeMap::new();
        for validator in &validators {
            let key = ConcreteStorageKey(concrete_storage_key(&[&[0], validator]));
            if let ConcreteRead::Present(bytes) =
                trace.expectation(SLASHING_CONTRACT_ADDRESS, key)?
                && !bytes.is_empty()
            {
                let block = exact_rlp(&bytes, "slashing validator jail block")?
                    .as_val::<u64>()
                    .map_err(|error| raw_integrity("slashing validator jail block", error))?;
                blocks.insert(*validator, block);
            }
        }
        Ok(Self { validators, blocks })
    }
}

pub(super) fn stage_trie_cleanup(
    basis: reward_scheduler::FinalChainRewardSchedulerBasis,
    trace: &mut FinalChainNativeRawTrace<'_>,
) -> Result<FinalChainPreparedRewardSchedulerSuccessor, FinalChainNativeSessionError> {
    if basis.skips_before_current() {
        return Ok(basis.plan_cleanup(&[], &BTreeMap::new()).successor);
    }
    let key = ConcreteStorageKey(slashing_jailed_validators_key());
    let rows = match trace.current(SLASHING_CONTRACT_ADDRESS, key)? {
        ConcreteRead::Present(bytes) if !bytes.is_empty() => JailRows::read(&bytes, trace)?,
        _ => return Ok(basis.plan_cleanup(&[], &BTreeMap::new()).successor),
    };
    let plan = basis.plan_cleanup(&rows.validators, &rows.blocks);
    if plan.ran {
        trace.put(
            SLASHING_CONTRACT_ADDRESS,
            key,
            encode_jailed_validators(&plan.retained_validators),
        )?;
    }
    Ok(plan.successor)
}

pub(super) fn slashing_jailed_validators_key() -> [u8; 32] {
    let mut key = [0_u8; 32];
    key[31] = 2;
    key
}

pub(super) fn encode_slashing_jailed_list(snapshot: &DposSnapshot) -> Vec<u8> {
    encode_jailed_validators(&snapshot.slashing_jailed_validators)
}

fn encode_jailed_validators(validators: &[[u8; 20]]) -> Vec<u8> {
    let mut list = rlp::RlpStream::new_list(validators.len());
    for validator in validators {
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
