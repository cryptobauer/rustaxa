//! Verifies native transaction and reward effects against retained state.
use super::*;
use crate::concrete_state_projection::FinalChainConcreteProjectionVersion;
use crate::native_projection_context::FinalChainNativeProjectionContext;
use crate::native_session::context_replay::ContextRead;
use rustaxa_storage::ConcreteStateReader;
use rustaxa_types::concrete_state::{ConcreteRead, ConcreteStateRead, ConcreteStorageKey};

impl FinalChainFinishedNativeTransition {
    pub(super) fn verify_trie_publication(
        &self,
        identity: &FinalChainProjectionIdentity,
        transactions: &[FinalChainEvmTransactionInput],
        projection: &FinalChainConcreteStateProjection,
        context: &FinalChainNativeProjectionContext,
    ) -> Result<FinalChainPreparedRewardSchedulerSuccessor> {
        let owner = &self.owner;
        let reader = owner
            .imported_concrete_reader()?
            .context("Missing imported account trie")?;
        let mut accounts = owner.projection_parent_accounts(
            &reader,
            identity,
            transactions,
            projection,
            context,
        )?;
        owner.apply_protocol_code_updates(identity.block_number, &mut accounts)?;
        let overlay = self.verify_trie_transactions(&reader, &mut accounts, projection, context)?;
        let rewards = &context.rewards;
        validate_native_context_reward_accounts(&accounts, &rewards.accounts)?;
        validate_slot_reads(&reader, &accounts, &overlay, &rewards.raw_reads)?;
        let witness = ContextRead::new(&rewards.accounts, &rewards.raw_reads)?;
        let successor = self
            .trie_rewards(&witness)?
            .context("Missing trie reward successor")?;
        witness.validate_consumed()?;
        ensure!(
            self.outcome.boundaries == rewards.boundaries
                && self.outcome.raw_mutations == rewards.raw_mutations
                && self.outcome.account_mutations == rewards.ordinary_mutations,
            "Native rewards differ from trie replay"
        );
        let prior_dpos_account = accounts.get(&DPOS_CONTRACT_ADDRESS).cloned();
        apply_reward_credits(&mut accounts, &rewards.ordinary_mutations)?;
        validate_native_context_final_storage(context, &projection.storage)?;
        let writes = rewards
            .raw_mutations
            .iter()
            .map(|write| (write.address, write.key))
            .collect::<BTreeSet<_>>();
        let mut storage_accounts = writes
            .iter()
            .map(|(address, _)| *address)
            .collect::<BTreeSet<_>>();
        let mut required = storage_accounts.clone();
        for effect in &projection.transaction_effects {
            let account_addresses = effect.accounts.iter().map(|row| row.address);
            required.extend(account_addresses.clone());
            if projection.version == FinalChainConcreteProjectionVersion::LogicalEffects {
                storage_accounts.extend(account_addresses);
            }
        }
        if accounts.get(&DPOS_CONTRACT_ADDRESS) != prior_dpos_account.as_ref() {
            required.insert(DPOS_CONTRACT_ADDRESS);
        }
        for row in &projection.accounts {
            let expected = accounts.get(&row.address);
            let actual = if row.raw_account_rlp.is_empty() {
                None
            } else {
                Some(account_queries::account_from_concrete_record(
                    rustaxa_storage::decode_physical_account(&row.raw_account_rlp)?,
                )?)
            };
            ensure!(
                account_matches(
                    expected,
                    actual.as_ref(),
                    storage_accounts.contains(&row.address)
                ),
                "Final account differs from transaction and native reward effects"
            );
            required.remove(&row.address);
        }
        ensure!(
            required.is_empty(),
            "Missing changed account in final projection"
        );
        for row in &projection.storage {
            let key = ConcreteStorageKey(row.key);
            if !writes.contains(&(row.contract, key)) && !overlay.contains_key(&(row.contract, key))
            {
                let expected = match retained_slot(&reader, row.contract, key)? {
                    ConcreteRead::Present(bytes) => bytes,
                    ConcreteRead::Absent | ConcreteRead::Tombstone => Vec::new(),
                };
                ensure!(
                    expected == row.value,
                    "Unchanged native slot differs from its retained value"
                );
            }
        }
        Ok(successor)
    }

    /// Runs publication's native transaction verification on historical fixture effects.
    #[cfg(feature = "production_integration_test")]
    pub fn verify_historical_native_transactions(
        &self,
        projection: &FinalChainConcreteStateProjection,
        context: &FinalChainNativeProjectionContext,
    ) -> Result<()> {
        let reader = self
            .owner
            .imported_concrete_reader()?
            .context("Missing imported account trie")?;
        let mut accounts = HashMap::new();
        for address in [DPOS_CONTRACT_ADDRESS, SLASHING_CONTRACT_ADDRESS] {
            if let Some(account) =
                account_queries::account_from_concrete_read(reader.account(address)?)?
            {
                accounts.insert(address, account);
            }
        }
        self.owner
            .apply_protocol_code_updates(self.plan.period, &mut accounts)?;
        self.verify_trie_transactions(&reader, &mut accounts, projection, context)?;
        Ok(())
    }

    fn verify_trie_transactions(
        &self,
        reader: &ConcreteStateReader,
        accounts: &mut HashMap<[u8; 20], Account>,
        projection: &FinalChainConcreteStateProjection,
        context: &FinalChainNativeProjectionContext,
    ) -> Result<SlotOverlay> {
        use crate::native_projection_context::{FinalChainLifecycleEvent, fold_lifecycle_raw};
        use crate::native_session::{
            FinalChainNativeRawOperation,
            context_replay::validate_native_context_transaction_storage,
        };
        let fold = fold_lifecycle_raw(context)?;
        let mut overlay = SlotOverlay::new();
        let mut calls = native_session::TrieCalls::default();
        let contracts = [DPOS_CONTRACT_ADDRESS, SLASHING_CONTRACT_ADDRESS];
        let commitments = |accounts: &HashMap<_, Account>| {
            contracts.map(|address| {
                accounts
                    .get(&address)
                    .map(|account| {
                        (
                            account.storage_root_hash,
                            (account.code_hash, account.code_size),
                        )
                    })
                    .unwrap_or_default()
            })
        };
        for effect in &projection.transaction_effects {
            let tx = u32::try_from(effect.index)?;
            let delta = fold
                .transactions
                .get(&tx)
                .context("Missing native transaction lifecycle")?;
            validate_native_context_transaction_storage(delta, effect)?;
            let receipt = context
                .lifecycle
                .get(usize::try_from(tx)?)
                .context("Missing transaction receipt")?;
            ensure!(
                receipt.transaction_position == tx,
                "Native transaction receipt mismatch"
            );
            let mut aliases = std::collections::BTreeMap::new();
            for event in &receipt.events {
                match event {
                    FinalChainLifecycleEvent::NativeStarted { sequence, .. } => {
                        let index = usize::try_from(*sequence)?;
                        let call = context
                            .invocations
                            .get(index)
                            .context("Missing native invocation")?;
                        let invocation = projection
                            .invocations
                            .get(index)
                            .context("Missing concrete invocation")?;
                        validate_slot_reads(reader, accounts, &overlay, &call.raw_reads)?;
                        let new_aliases =
                            self.replay_trie_invocation(&mut calls, call, invocation)?;
                        for write in &call.raw_mutations {
                            let bytes = match &write.operation {
                                FinalChainNativeRawOperation::Put(value) => {
                                    value.as_bytes().to_vec()
                                }
                                FinalChainNativeRawOperation::Delete => Vec::new(),
                            };
                            aliases.remove(&(write.address, write.key));
                            overlay.insert((write.address, write.key), bytes);
                        }
                        for alias in new_aliases {
                            use crate::native_session::FinalChainNativeInputAliasScope;
                            if call.request.depth > 0
                                && alias.scope == FinalChainNativeInputAliasScope::SharedJournal
                                && alias.length == 32
                            {
                                aliases.insert((alias.address, alias.key), *sequence);
                            }
                        }
                    }
                    FinalChainLifecycleEvent::NativeInputChanged {
                        sequence,
                        address,
                        key,
                        previous,
                        value,
                    } => {
                        let slot = (*address, *key);
                        ensure!(
                            aliases.get(&slot) == Some(sequence)
                                && overlay
                                    .get(&slot)
                                    .is_some_and(|bytes| bytes.as_slice() == previous),
                            "Unauthenticated retained native input"
                        );
                        overlay.insert(slot, value.to_vec());
                    }
                    FinalChainLifecycleEvent::AccountReset { address, .. } => {
                        aliases.retain(|(owner, _), _| owner != address);
                        overlay.retain(|(owner, _), _| owner != address);
                    }
                    _ => {}
                }
            }
            let before = commitments(accounts);
            apply_concrete_account_projection(accounts, &effect.accounts)?;
            let after = commitments(accounts);
            for (index, address) in contracts.into_iter().enumerate() {
                ensure!(
                    before[index].1 == after[index].1,
                    "Native contract code changed during transaction"
                );
                if delta.values.keys().any(|(owner, _)| *owner == address) {
                    ensure!(
                        effect
                            .accounts
                            .iter()
                            .any(|row| row.address == address && !row.raw_account_rlp.is_empty()),
                        "Missing account for native storage mutation"
                    );
                } else if projection.version == FinalChainConcreteProjectionVersion::TrieRoots {
                    ensure!(
                        before[index].0 == after[index].0,
                        "Unexplained transaction native storage root"
                    );
                }
            }
        }
        ensure!(
            calls.stake_delta == self.stake_delta,
            "Deferred stake and vote counts differ from replay"
        );
        Ok(overlay)
    }
}

type SlotOverlay = BTreeMap<([u8; 20], ConcreteStorageKey), Vec<u8>>;

fn validate_slot_reads(
    reader: &ConcreteStateReader,
    accounts: &HashMap<[u8; 20], Account>,
    overlay: &SlotOverlay,
    reads: &[crate::native_projection_context::FinalChainNativeRawRead],
) -> Result<()> {
    for read in reads {
        let value = if let Some(bytes) = overlay.get(&(read.address, read.key)) {
            ConcreteRead::Present(bytes.clone())
        } else if accounts.contains_key(&read.address) {
            retained_slot(reader, read.address, read.key)?
        } else {
            ConcreteRead::Absent
        };
        ensure!(
            (value == read.value
                || matches!((&value, &read.value), (ConcreteRead::Present(bytes), ConcreteRead::Tombstone | ConcreteRead::Absent) if bytes.is_empty() && overlay.contains_key(&(read.address, read.key)))),
            "Native storage read differs from authenticated state"
        );
    }
    Ok(())
}

fn account_matches(
    expected: Option<&Account>,
    actual: Option<&Account>,
    storage_changed: bool,
) -> bool {
    match (expected, actual) {
        (Some(expected), Some(actual)) => {
            expected.nonce == actual.nonce
                && expected.balance.as_u256() == actual.balance.as_u256()
                && expected.code_hash == actual.code_hash
                && expected.code_size == actual.code_size
                // The sealed concrete transition authenticates each changed storage root.
                && (storage_changed || expected.storage_root_hash == actual.storage_root_hash)
        }
        (None, None) => true,
        _ => false,
    }
}

fn apply_reward_credits(
    accounts: &mut HashMap<[u8; 20], Account>,
    credits: &[native_session::FinalChainNativeOrdinaryMutation],
) -> Result<()> {
    use native_session::FinalChainNativeOrdinaryMutation::{BalanceReplace, Touch};
    if credits.is_empty() {
        return Ok(());
    }
    for credit in credits {
        let (address, expected_exists) = match credit {
            BalanceReplace {
                address,
                expected_exists,
                ..
            }
            | Touch {
                address,
                expected_exists,
            } => (*address, *expected_exists),
            _ => anyhow::bail!("Unexpected native rewards account operation"),
        };
        ensure!(
            address == DPOS_CONTRACT_ADDRESS && accounts.contains_key(&address) == expected_exists,
            "DPoS reward account existence mismatch"
        );
        let account = accounts.entry(address).or_insert_with(empty_account);
        if let BalanceReplace {
            expected,
            replacement,
            ..
        } = credit
        {
            let amount = call_account_balance(expected)?;
            let next = call_account_balance(replacement)?;
            ensure!(
                account.balance.as_u256() == &amount && next > amount,
                "Invalid DPoS reward credit"
            );
            account.balance.replace_after_mutation(next);
        }
    }
    // The journal deletes a touched empty account at settlement.
    if accounts.get(&DPOS_CONTRACT_ADDRESS).is_some_and(|account| {
        account.nonce.is_zero() && account.balance.is_zero() && account.code_size == 0
    }) {
        accounts.remove(&DPOS_CONTRACT_ADDRESS);
    }
    Ok(())
}

fn retained_slot(
    reader: &ConcreteStateReader,
    address: [u8; 20],
    key: ConcreteStorageKey,
) -> Result<ConcreteRead<Vec<u8>>> {
    Ok(reader
        .verify_storage_path(address, key)?
        .native_value(reader.identity(), reader.storage(address, key))?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use native_session::FinalChainNativeOrdinaryMutation::{BalanceReplace, Touch};

    #[test]
    fn native_read_rejects_forged_and_stale_journal_values() -> Result<()> {
        use crate::native_projection_context::FinalChainNativeRawRead;
        use rustaxa_storage::ConcreteStateLifecycle;
        let path = crate::test_paths::new_path("native-journal-overlay");
        let lifecycle = ConcreteStateLifecycle::create_fresh_exclusive(
            &path,
            [1; 32],
            Default::default(),
            Vec::new(),
        )?;
        let identity = lifecycle.observation()?.committed;
        let reader = lifecycle.reader_source().at_committed(identity)?;
        let address = DPOS_CONTRACT_ADDRESS;
        let key = ConcreteStorageKey([3; 32]);
        let accounts = HashMap::new();
        let mut overlay = SlotOverlay::new();
        let mut read = FinalChainNativeRawRead {
            address,
            key,
            value: ConcreteRead::Absent,
        };
        validate_slot_reads(&reader, &accounts, &overlay, std::slice::from_ref(&read))?;
        read.value = ConcreteRead::Present(vec![4]);
        assert!(
            validate_slot_reads(&reader, &accounts, &overlay, std::slice::from_ref(&read)).is_err()
        );
        overlay.insert((address, key), vec![4]);
        validate_slot_reads(&reader, &accounts, &overlay, std::slice::from_ref(&read))?;
        overlay.insert((address, key), vec![5]);
        assert!(validate_slot_reads(&reader, &accounts, &overlay, &[read]).is_err());
        drop(reader);
        drop(lifecycle);
        std::fs::remove_dir_all(path)?;
        Ok(())
    }

    #[test]
    fn reward_credits_observe_prior_grants_and_touches() {
        let touch = Touch {
            address: DPOS_CONTRACT_ADDRESS,
            expected_exists: false,
        };
        let grant = |before: u32, after: u32| BalanceReplace {
            address: DPOS_CONTRACT_ADDRESS,
            expected_exists: true,
            expected: before.into(),
            replacement: after.into(),
        };
        let mut accounts = HashMap::new();
        apply_reward_credits(&mut accounts, std::slice::from_ref(&touch)).unwrap();
        assert!(accounts.is_empty());
        apply_reward_credits(&mut accounts, &[touch, grant(0, 10), grant(10, 24)]).unwrap();
        assert_eq!(
            *accounts[&DPOS_CONTRACT_ADDRESS].balance.as_u256(),
            U256::from(24)
        );
        assert!(apply_reward_credits(&mut accounts, &[grant(0, 10)]).is_err());
        assert!(apply_reward_credits(&mut accounts, &[grant(24, 1)]).is_err());
    }
}
