//! Folds authority-checked native events into ordered raw storage effects.

use super::*;
use rustaxa_types::concrete_state::ConcreteRead;

#[derive(Default)]
pub(crate) struct LifecycleTransactionRaw {
    pub values: BTreeMap<RawIdentity, Vec<u8>>,
    pub initially_absent: BTreeSet<RawIdentity>,
    pub created: BTreeSet<RawIdentity>,
    pub erased: BTreeMap<RawIdentity, Vec<LifecycleErasedMutation>>,
}

#[derive(Clone, Debug)]
pub(crate) struct LifecycleErasedMutation {
    pub sequence: u64,
    pub observed: usize,
    pub reset: usize,
    pub value: Vec<u8>,
}

/// At a phase boundary, the storage reader can classify a deleted row as absent,
/// a tombstone, or present with empty bytes.
fn same_persisted_value(left: &ConcreteRead<Vec<u8>>, right: &ConcreteRead<Vec<u8>>) -> bool {
    match (left, right) {
        (ConcreteRead::Present(a), ConcreteRead::Present(b)) => a == b,
        (ConcreteRead::Present(v), ConcreteRead::Absent | ConcreteRead::Tombstone)
        | (ConcreteRead::Absent | ConcreteRead::Tombstone, ConcreteRead::Present(v)) => {
            v.is_empty()
        }
        _ => true,
    }
}

/// Folds only authority-checked events. This does not change native replay state.
pub(crate) fn fold_lifecycle_raw(
    context: &FinalChainNativeProjectionContext,
) -> Result<LifecycleRawFold> {
    let mut result = LifecycleRawFold::default();
    // A mutation needs a read or a preceding write from the same invocation.
    let mut known = BTreeMap::<RawIdentity, (Option<(u32, usize)>, ConcreteRead<Vec<u8>>)>::new();
    let mut next = 0usize;
    let mut previous_tx = None;
    for receipt in &context.lifecycle {
        let tx = receipt.transaction_position;
        ensure!(
            previous_tx.is_none_or(|v| v < tx),
            "FINAL_CHAIN_NATIVE_LIFECYCLE_TRANSACTION_ORDER"
        );
        previous_tx = Some(tx);
        ensure!(
            receipt.event_count == receipt.events.len(),
            "FINAL_CHAIN_NATIVE_LIFECYCLE_EVENT_COUNT"
        );
        let mut frames = BTreeMap::<usize, Option<usize>>::new();
        let mut creations = BTreeMap::<usize, ([u8; 20], Option<usize>)>::new();
        let mut consumed = BTreeSet::new();
        let mut active: Option<usize> = None;
        let mut observed = 0usize;
        let mut ended = false;
        let mut delta = LifecycleTransactionRaw::default();
        let mut pending = BTreeMap::<RawIdentity, BTreeMap<u64, (usize, Vec<u8>)>>::new();
        for (ordinal, event) in receipt.events.iter().enumerate() {
            ensure!(!ended, "FINAL_CHAIN_NATIVE_LIFECYCLE_AFTER_END");
            match event {
                FinalChainLifecycleEvent::FrameOpened { parent } => {
                    ensure!(
                        active.is_none() && parent.is_none_or(|id| frames.contains_key(&id)),
                        "FINAL_CHAIN_NATIVE_LIFECYCLE_FRAME"
                    );
                    frames.insert(ordinal, *parent);
                }
                FinalChainLifecycleEvent::AccountCreated {
                    address,
                    frame,
                    saved_absent,
                } => {
                    ensure!(
                        *saved_absent && frame.is_none_or(|id| frames.contains_key(&id)),
                        "FINAL_CHAIN_NATIVE_LIFECYCLE_CREATION"
                    );
                    creations.insert(ordinal, (*address, *frame));
                }
                FinalChainLifecycleEvent::AccountReset {
                    address,
                    creation,
                    rollback_frame,
                } => {
                    ensure!(
                        active.is_none() && consumed.insert(*creation),
                        "FINAL_CHAIN_NATIVE_LIFECYCLE_RESET"
                    );
                    let (owner, mut frame) = creations.get(creation).copied().ok_or_else(|| {
                        anyhow::anyhow!("FINAL_CHAIN_NATIVE_LIFECYCLE_CREATION_MISSING")
                    })?;
                    ensure!(
                        owner == *address && frames.contains_key(rollback_frame),
                        "FINAL_CHAIN_NATIVE_LIFECYCLE_RESET_OWNER"
                    );
                    while let Some(id) = frame {
                        if id == *rollback_frame {
                            break;
                        }
                        frame = frames.get(&id).copied().flatten();
                    }
                    ensure!(
                        frame == Some(*rollback_frame),
                        "FINAL_CHAIN_NATIVE_LIFECYCLE_RESET_ANCESTRY"
                    );
                    known.retain(|(owner, _), _| owner != address);
                    result.final_values.retain(|(owner, _), _| owner != address);
                    result.absent_accounts.insert(*address);
                    let erased_keys = pending
                        .keys()
                        .filter(|(owner, _)| owner == address)
                        .cloned()
                        .collect::<Vec<_>>();
                    for key in erased_keys {
                        let observations = pending.get(&key).expect("collected key exists");
                        delta.erased.insert(
                            key,
                            observations
                                .iter()
                                .map(|(sequence, (observed, value))| LifecycleErasedMutation {
                                    sequence: *sequence,
                                    observed: *observed,
                                    reset: ordinal,
                                    value: value.clone(),
                                })
                                .collect(),
                        );
                    }
                    delta.values.retain(|(owner, _), _| owner != address);
                    delta.initially_absent.retain(|(owner, _)| owner != address);
                    delta.created.retain(|(owner, _)| owner != address);
                }
                FinalChainLifecycleEvent::NativeStarted {
                    transaction,
                    sequence,
                } => {
                    ensure!(
                        active.is_none() && *transaction == tx,
                        "FINAL_CHAIN_NATIVE_LIFECYCLE_START"
                    );
                    let call = context.invocations.get(next).ok_or_else(|| {
                        anyhow::anyhow!("FINAL_CHAIN_NATIVE_LIFECYCLE_CALL_MISSING")
                    })?;
                    ensure!(
                        call.request.id.transaction.as_u32() == tx
                            && call.request.id.sequence == *sequence,
                        "FINAL_CHAIN_NATIVE_LIFECYCLE_CALL_ORDER"
                    );
                    for read in &call.raw_reads {
                        let key = (read.address, read.key);
                        if let Some((phase, prior)) = known.get(&key) {
                            let consistent = if phase.is_some_and(|(prior_tx, _)| prior_tx == tx) {
                                prior == &read.value
                            } else {
                                same_persisted_value(prior, &read.value)
                            };
                            ensure!(
                                consistent,
                                "FINAL_CHAIN_NATIVE_CONTEXT_RAW_READ_LINEAGE_MISMATCH"
                            );
                        } else if result.absent_accounts.contains(&read.address) {
                            ensure!(
                                matches!(read.value, ConcreteRead::Absent),
                                "FINAL_CHAIN_NATIVE_CONTEXT_RAW_READ_LINEAGE_MISMATCH"
                            );
                        }
                        known.insert(key, (Some((tx, next)), read.value.clone()));
                    }
                    active = Some(next);
                }
                FinalChainLifecycleEvent::NativeObserved {
                    transaction,
                    sequence,
                } => {
                    let index = active.take().ok_or_else(|| {
                        anyhow::anyhow!("FINAL_CHAIN_NATIVE_LIFECYCLE_END_WITHOUT_START")
                    })?;
                    let call = &context.invocations[index];
                    ensure!(
                        *transaction == tx && call.request.id.sequence == *sequence,
                        "FINAL_CHAIN_NATIVE_LIFECYCLE_END_MISMATCH"
                    );
                    for mutation in &call.raw_mutations {
                        let key = (mutation.address, mutation.key);
                        ensure!(
                            known.get(&key).is_some_and(|(phase, value)| {
                                *phase == Some((tx, index)) && value == &mutation.expected
                            }),
                            "FINAL_CHAIN_NATIVE_CONTEXT_RAW_EXPECTED_MISMATCH"
                        );
                        if !delta.values.contains_key(&key)
                            && !matches!(&mutation.expected, ConcreteRead::Present(v) if !v.is_empty())
                        {
                            delta.initially_absent.insert(key);
                        }
                        if matches!(&mutation.operation, FinalChainNativeRawOperation::Put(_)) {
                            delta.created.insert(key);
                        }
                        let value = match &mutation.operation {
                            FinalChainNativeRawOperation::Put(v) => v.as_bytes().to_vec(),
                            FinalChainNativeRawOperation::Delete => Vec::new(),
                        };
                        delta.erased.remove(&key);
                        pending
                            .entry(key)
                            .or_default()
                            .insert(*sequence, (ordinal, value.clone()));
                        known.insert(
                            key,
                            (Some((tx, index)), ConcreteRead::Present(value.clone())),
                        );
                        delta.values.insert(key, value.clone());
                        result.final_values.insert(key, value);
                    }
                    next += 1;
                    observed += 1;
                }
                FinalChainLifecycleEvent::NativeInputChanged {
                    sequence,
                    address,
                    key,
                    previous,
                    value,
                } => {
                    let slot = (*address, *key);
                    let source = pending
                        .get(&slot)
                        .and_then(|writes| writes.last_key_value());
                    let current = known.get(&slot).and_then(|(_, prior)| match prior {
                        ConcreteRead::Present(bytes) => Some(bytes.as_slice()),
                        _ => None,
                    });
                    ensure!(
                        active.is_none()
                            && previous != value
                            && source.is_some_and(|(last, _)| last == sequence)
                            && current == Some(previous.as_slice()),
                        "Native input change has no matching live write"
                    );
                    let index = usize::try_from(*sequence)?;
                    known.insert(
                        slot,
                        (Some((tx, index)), ConcreteRead::Present(value.to_vec())),
                    );
                    delta.values.insert(slot, value.to_vec());
                    result.final_values.insert(slot, value.to_vec());
                }
                FinalChainLifecycleEvent::TransactionEnd { observations } => {
                    ensure!(
                        active.is_none()
                            && *observations == observed
                            && ordinal + 1 == receipt.events.len(),
                        "FINAL_CHAIN_NATIVE_LIFECYCLE_TERMINAL"
                    );
                    ended = true;
                }
            }
        }
        ensure!(
            ended && active.is_none(),
            "FINAL_CHAIN_NATIVE_LIFECYCLE_UNSEALED"
        );
        result.transactions.insert(tx, delta);
    }
    ensure!(
        next == context.invocations.len(),
        "FINAL_CHAIN_NATIVE_LIFECYCLE_CALL_COUNT"
    );
    for read in &context.rewards.raw_reads {
        let key = (read.address, read.key);
        if let Some((_, prior)) = known.get(&key) {
            ensure!(
                same_persisted_value(prior, &read.value),
                "FINAL_CHAIN_NATIVE_CONTEXT_RAW_READ_LINEAGE_MISMATCH"
            );
        } else if result.absent_accounts.contains(&read.address) {
            ensure!(
                matches!(read.value, ConcreteRead::Absent),
                "FINAL_CHAIN_NATIVE_CONTEXT_RAW_READ_LINEAGE_MISMATCH"
            );
        }
        known.insert(key, (None, read.value.clone()));
    }
    for mutation in &context.rewards.raw_mutations {
        let key = (mutation.address, mutation.key);
        ensure!(
            known
                .get(&key)
                .is_some_and(|(phase, value)| phase.is_none() && value == &mutation.expected),
            "FINAL_CHAIN_NATIVE_CONTEXT_RAW_EXPECTED_MISMATCH"
        );
        let value = match &mutation.operation {
            FinalChainNativeRawOperation::Put(v) => v.as_bytes().to_vec(),
            FinalChainNativeRawOperation::Delete => Vec::new(),
        };
        known.insert(key, (None, ConcreteRead::Present(value.clone())));
        result.final_values.insert(key, value);
    }
    Ok(result)
}
