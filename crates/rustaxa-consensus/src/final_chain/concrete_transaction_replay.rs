//! Replays root-bound transaction effects before cleanup and rewards.

use super::*;
use crate::concrete_state_projection::FinalChainConcreteTransactionEffect;

#[cfg(test)]
mod replay_reuse_tests;

impl FinalChain {
    /// Applies and checks each effect against the current sequential state.
    ///
    /// Keeps one set of delayed eligibility and slashing snapshots across the
    /// transaction loop and returns the account and DPoS state after the effects.
    #[allow(
        clippy::too_many_arguments,
        reason = "Replay combines the historical state with separate transaction and block inputs."
    )]
    pub(super) fn replay_concrete_transaction_effects(
        &self,
        identity: &FinalChainProjectionIdentity,
        head: FinalChainBlockNumber,
        transactions: &[FinalChainEvmTransactionInput],
        transaction_effects: &[FinalChainConcreteTransactionEffect],
        native_replay: &mut Option<native_session::FinalChainNativeSession<'_>>,
        native_context: Option<
            &crate::native_projection_context::FinalChainNativeProjectionContext,
        >,
        delayed_view: Option<&std::rc::Rc<native_session::frozen_eligibility::FrozenEligibility>>,
        bounded_native_code: Option<([u8; 32], u64)>,
        mut accounts: HashMap<[u8; 20], Account>,
        mut dpos_snapshot: DposSnapshot,
    ) -> Result<(HashMap<[u8; 20], Account>, DposSnapshot)> {
        let block_number = identity.block_number;
        let block_author = identity.block_author;
        self.advance_reward_reference_graph_block(&mut dpos_snapshot, block_number)?;
        let mut dpos_gas_snapshot = dpos_snapshot.clone();
        let mut dpos_eligibility_read_snapshot = None;
        let mut slashing_read_snapshot = None;
        let delayed_snapshot_block =
            FinalChainBlockNumber::new(head.as_u64().saturating_sub(self.dpos_delegation_delay));
        let slashing_validator_snapshot = {
            let snapshots = self
                .dpos_snapshots
                .lock()
                .map_err(|_| anyhow::anyhow!("final-chain DPoS snapshot lock poisoned"))?;
            Some(
                snapshots
                    .get(&delayed_snapshot_block)
                    .cloned()
                    .ok_or_else(|| {
                        anyhow::anyhow!(
                            "slashing delayed validator snapshot is unavailable at {}",
                            delayed_snapshot_block.as_u64()
                        )
                    })?,
            )
        };

        let extended = !self.pre_magnolia_fee_reward_period(block_number);
        let mut validated_snapshot = None;
        let mut lifecycle_fold = None;
        for (transaction, effect) in transactions.iter().zip(transaction_effects) {
            #[cfg(test)]
            replay_reuse_tests::change_before_snapshot(effect.index, &mut dpos_snapshot);
            let mut semantic_changes = BTreeMap::new();
            let mut replay_boundary = None;
            anyhow::ensure!(
                transaction.position.as_u32() as u64 == effect.index
                    && encode_concrete_evm_transaction(transaction) == effect.transaction_rlp,
                "FINAL_CHAIN_CONCRETE_TRANSACTION_EFFECT_IDENTITY_MISMATCH"
            );
            let empty_native_effect = effect.invocations.is_empty()
                && effect.storage.is_empty()
                && native_context.is_some()
                && native_replay
                    .as_ref()
                    .is_some_and(|replay| replay.projection_snapshot() == &dpos_snapshot);
            let reuse_boundary =
                empty_native_effect && validated_snapshot.as_ref() == Some(&dpos_snapshot);
            #[cfg(test)]
            let reuse_boundary = replay_reuse_tests::record_boundary(effect.index, reuse_boundary);
            // A reused boundary already owns an exact copy of the active snapshot.
            let dpos_before_effect = validated_snapshot
                .take()
                .filter(|_| reuse_boundary)
                .unwrap_or_else(|| dpos_snapshot.clone());
            if !reuse_boundary
                && let (Some(replay), Some(context)) = (native_replay.as_mut(), native_context)
            {
                let boundary =
                    canonical_concrete_precompile_storage(replay.projection_snapshot(), extended)?;
                let mut previous = None;
                for invocation in &effect.invocations {
                    let index = usize::try_from(invocation.sequence)?;
                    let context = context.invocations.get(index).ok_or_else(|| {
                        anyhow::anyhow!("FINAL_CHAIN_NATIVE_CONTEXT_SEQUENCE_MISSING")
                    })?;
                    let before = previous.as_ref().unwrap_or(&boundary);
                    replay.replay_context(context, invocation)?;
                    let after = canonical_concrete_precompile_storage(
                        replay.projection_snapshot(),
                        extended,
                    )?;
                    for key in before
                        .keys()
                        .chain(after.keys())
                        .copied()
                        .collect::<BTreeSet<_>>()
                    {
                        if !concrete_storage_values_equivalent(before.get(&key), after.get(&key)) {
                            semantic_changes
                                .insert(key, (invocation.sequence, after.get(&key).cloned()));
                        }
                    }
                    previous = Some(after);
                }
                replay_boundary = Some(boundary);
            }
            // The marker-bound kind is a calldata/address planning hint. Empty
            // calldata can execute code created by an earlier transaction, so
            // use the sequential account state before selecting native replay.
            let is_native_envelope =
                concrete_native_envelope_kind(transaction.kind, transaction.receiver, &accounts);
            if is_native_envelope {
                let native_transaction = FinalizationTransaction {
                    hash: transaction.hash,
                    sender: transaction.sender,
                    receiver: transaction.receiver,
                    nonce: transaction.nonce.clone(),
                    value: transaction.value,
                    gas_price: transaction.gas_price,
                    gas_limit: transaction.gas_limit,
                    data: transaction.data.clone(),
                    rlp: transaction.rlp.clone(),
                };
                let execution = self.execute_native_transactions_from_state_with_delayed(
                    block_number,
                    std::slice::from_ref(&native_transaction),
                    accounts.clone(),
                    dpos_snapshot.clone(),
                    false,
                    (
                        delayed_view.map(|view| view.as_ref()),
                        native_context.is_some(),
                    ),
                )?;
                let mut expected_accounts = execution.accounts;
                if self.pre_magnolia_fee_reward_period(block_number) {
                    self.credit_pre_magnolia_pbft_fee_reward(
                        &mut expected_accounts,
                        block_author,
                        total_transaction_fees(&execution.transaction_fees)?,
                    )?;
                }
                let receipt = execution.receipts.first().ok_or_else(|| {
                    anyhow::anyhow!("FINAL_CHAIN_CONCRETE_NATIVE_RECEIPT_MISSING")
                })?;
                validate_concrete_native_execution_result(effect, receipt)?;
                validate_concrete_native_account_effect(
                    &accounts,
                    &expected_accounts,
                    &effect.accounts,
                )?;

                // The invocation transcript is an independent semantic witness
                // for top-level precompile output/error/gas. Replay it from the
                // same pre-transaction state and require it to reach the same
                // native DPoS state as the full envelope kernel.
                let replay_dpos = if let Some(replay) = native_replay.as_ref() {
                    replay.projection_snapshot()
                } else {
                    for invocation in &effect.invocations {
                        self.replay_concrete_precompile_invocation(
                            block_number,
                            invocation,
                            ConcreteNativeReplayState {
                                dpos_snapshot: &mut dpos_snapshot,
                                dpos_gas_snapshot: &mut dpos_gas_snapshot,
                                accounts: &mut accounts,
                                head_block_number: head,
                                dpos_eligibility_read_snapshot: &mut dpos_eligibility_read_snapshot,
                                slashing_validator_snapshot: slashing_validator_snapshot.as_ref(),
                                slashing_read_snapshot: &mut slashing_read_snapshot,
                            },
                        )?;
                    }
                    &dpos_snapshot
                };
                anyhow::ensure!(
                    replay_dpos == &execution.dpos_snapshot,
                    "FINAL_CHAIN_CONCRETE_NATIVE_DPOS_EFFECT_MISMATCH"
                );
                dpos_snapshot = execution.dpos_snapshot;
                accounts = expected_accounts;
                // Exact code/storage metadata follows nonce/balance parity.
                apply_concrete_account_projection(&mut accounts, &effect.accounts)?;
            } else {
                if let Some(replay) = native_replay.as_ref() {
                    // No invocation ran on a reused boundary. The active snapshot
                    // still equals the replay state checked above.
                    if !reuse_boundary {
                        dpos_snapshot = replay.projection_snapshot().clone();
                    }
                } else {
                    for invocation in &effect.invocations {
                        self.replay_concrete_precompile_invocation(
                            block_number,
                            invocation,
                            ConcreteNativeReplayState {
                                dpos_snapshot: &mut dpos_snapshot,
                                dpos_gas_snapshot: &mut dpos_gas_snapshot,
                                accounts: &mut accounts,
                                head_block_number: head,
                                dpos_eligibility_read_snapshot: &mut dpos_eligibility_read_snapshot,
                                slashing_validator_snapshot: slashing_validator_snapshot.as_ref(),
                                slashing_read_snapshot: &mut slashing_read_snapshot,
                            },
                        )?;
                    }
                }
                apply_concrete_account_projection(&mut accounts, &effect.accounts)?;
            }
            if let Some(expected_code) = bounded_native_code {
                let account = accounts
                    .get(&DPOS_CONTRACT_ADDRESS)
                    .ok_or_else(|| anyhow::anyhow!("FINAL_CHAIN_NATIVE_CONTEXT_ACCOUNT_DELETED"))?;
                anyhow::ensure!(
                    (account.code_hash, account.code_size) == expected_code,
                    "FINAL_CHAIN_NATIVE_CONTEXT_CODE_CHANGED"
                );
            }
            if let Some(context) = native_context {
                let fold = match &lifecycle_fold {
                    Some(fold) => fold,
                    None => lifecycle_fold.insert(
                        crate::native_projection_context::fold_lifecycle_raw(context)?,
                    ),
                };
                let delta = fold
                    .transactions
                    .get(&u32::try_from(effect.index)?)
                    .ok_or_else(|| {
                        anyhow::anyhow!("FINAL_CHAIN_NATIVE_LIFECYCLE_TRANSACTION_MISSING")
                    })?;
                let transient_rows = validate_native_context_transaction_storage(delta, effect)?;
                // Lifecycle validation binds the empty raw row list to this effect.
                // With identical snapshots under the same period rules, the
                // canonical rows and all transition checks repeat the prior success.
                let unchanged = empty_native_effect && dpos_snapshot == dpos_before_effect;
                if reuse_boundary && unchanged {
                    validated_snapshot = Some(dpos_before_effect);
                    #[cfg(test)]
                    replay_reuse_tests::record_completion(effect.index);
                    continue;
                }
                #[cfg(test)]
                replay_reuse_tests::record_full_transition(effect.index);
                let mut reset_covered = BTreeSet::new();
                let empty_provenance = BTreeMap::new();
                let mut reset_provenance = &empty_provenance;
                let start = canonical_concrete_precompile_storage(&dpos_before_effect, extended)?;
                if reuse_boundary || replay_boundary.as_ref() == Some(&start) {
                    reset_provenance = &delta.erased;
                    for (key, (sequence, after)) in &semantic_changes {
                        if reset_covers_semantic_change(delta, *key, *sequence, after.as_ref()) {
                            reset_covered.insert(*key);
                        }
                    }
                }
                validate_concrete_precompile_storage_transition_with_deferred_counters(
                    &dpos_before_effect,
                    &dpos_snapshot,
                    extended,
                    &effect.storage,
                    "TRANSACTION",
                    Some(&transient_rows),
                    Some((
                        &reset_covered,
                        effect.index,
                        &semantic_changes,
                        reset_provenance,
                    )),
                )?;
                // Only a completed empty transition can establish reuse. Clear
                // the prior success after any change or native evidence.
                validated_snapshot = unchanged.then_some(dpos_before_effect);
            } else {
                validate_concrete_precompile_storage_transition(
                    &dpos_before_effect,
                    &dpos_snapshot,
                    extended,
                    &effect.storage,
                    "TRANSACTION",
                )?;
            }
            #[cfg(test)]
            replay_reuse_tests::record_completion(effect.index);
        }
        Ok((accounts, dpos_snapshot))
    }
}
