//! Validates native transaction and terminal raw storage effects and reset evidence.

use super::*;

/// Compares canonical storage candidates while treating an absent trie row as
/// equivalent to a zero value. StateAPI omits zero-valued storage rows, whereas
/// the native snapshot intentionally retains zero candidates for validation.
pub(super) fn concrete_storage_values_equivalent(
    left: Option<&Vec<Vec<u8>>>,
    right: Option<&Vec<Vec<u8>>>,
) -> bool {
    match (left, right) {
        (Some(left), Some(right)) => left.iter().any(|value| right.contains(value)),
        (Some(values), None) | (None, Some(values)) => values.iter().any(Vec::is_empty),
        (None, None) => true,
    }
}

pub(super) fn reset_covers_semantic_change(
    delta: &crate::native_projection_context::LifecycleTransactionRaw,
    key: ([u8; 20], [u8; 32]),
    sequence: u64,
    after: Option<&Vec<Vec<u8>>>,
) -> bool {
    let raw_key = (
        key.0,
        rustaxa_types::concrete_state::ConcreteStorageKey(key.1),
    );
    !delta.values.contains_key(&raw_key)
        && delta.erased.get(&raw_key).is_some_and(|items| {
            items.iter().any(|item| {
                item.sequence == sequence
                    && item.observed < item.reset
                    && concrete_storage_values_equivalent(Some(&vec![item.value.clone()]), after)
            })
        })
}

pub(super) fn validate_concrete_precompile_storage_transition(
    before: &DposSnapshot,
    after: &DposSnapshot,
    extended_validator_active: bool,
    rows: &[FinalChainConcreteStorageProjection],
    boundary: &str,
) -> Result<(), anyhow::Error> {
    validate_concrete_precompile_storage_transition_with_deferred_counters(
        before,
        after,
        extended_validator_active,
        rows,
        boundary,
        None,
        None,
    )
}

pub(super) type ResetSlot = ([u8; 20], [u8; 32]);
pub(super) type ResetHistory = BTreeMap<ResetSlot, (u64, Option<Vec<Vec<u8>>>)>;
pub(super) type ErasedHistory = BTreeMap<
    ([u8; 20], rustaxa_types::concrete_state::ConcreteStorageKey),
    Vec<crate::native_projection_context::LifecycleErasedMutation>,
>;
pub(super) type ResetEvidence<'a> = (
    &'a BTreeSet<ResetSlot>,
    u64,
    &'a ResetHistory,
    &'a ErasedHistory,
);

/// Validates selected staged-native transitions with the two Go end-block
/// aggregate counters kept in their raw period-start state until rewards finish.
/// Every other changed semantic row remains required at the transaction boundary.
pub(super) fn validate_concrete_precompile_storage_transition_with_deferred_counters(
    before: &DposSnapshot,
    after: &DposSnapshot,
    extended_validator_active: bool,
    rows: &[FinalChainConcreteStorageProjection],
    boundary: &str,
    transient_rows: Option<&BTreeSet<([u8; 20], [u8; 32])>>,
    reset_evidence: Option<ResetEvidence<'_>>,
) -> Result<(), anyhow::Error> {
    let before_iterable_count_keys = canonical_concrete_iterable_count_keys(before);
    let before = canonical_concrete_precompile_storage(before, extended_validator_active)?;
    let after = canonical_concrete_precompile_storage(after, extended_validator_active)?;
    let actual = rows
        .iter()
        .map(|row| ((row.contract, row.key), row.value.as_slice()))
        .collect::<BTreeMap<_, _>>();

    let deferred = [
        (DPOS_CONTRACT_ADDRESS, concrete_storage_key(&[&[4]])),
        (DPOS_CONTRACT_ADDRESS, concrete_storage_key(&[&[5]])),
    ];
    anyhow::ensure!(
        transient_rows.is_none() || deferred.iter().all(|key| !actual.contains_key(key)),
        "FINAL_CHAIN_CONCRETE_STORAGE_PREMATURE_AGGREGATE_WRITE:{boundary}"
    );
    for (key, value) in &actual {
        anyhow::ensure!(
            key.0 == DPOS_CONTRACT_ADDRESS || key.0 == SLASHING_CONTRACT_ADDRESS,
            "FINAL_CHAIN_CONCRETE_STORAGE_CONTRACT_UNSUPPORTED:{boundary}"
        );
        if let Some(expected) = after.get(key) {
            anyhow::ensure!(
                expected
                    .iter()
                    .any(|candidate| candidate.as_slice() == *value),
                "FINAL_CHAIN_CONCRETE_STORAGE_VALUE_MISMATCH:{boundary}"
            );
        } else {
            let retained_zero_iterable_count = before.contains_key(key)
                && before_iterable_count_keys.contains(key)
                && *value == [0_u8; 4];
            anyhow::ensure!(
                ((before.contains_key(key)
                    || transient_rows.is_some_and(|rows| rows.contains(key)))
                    && value.is_empty())
                    || retained_zero_iterable_count,
                "FINAL_CHAIN_CONCRETE_STORAGE_TOMBSTONE_MISMATCH:{boundary}"
            );
        }
    }

    for key in before.keys().chain(after.keys()).collect::<BTreeSet<_>>() {
        if transient_rows.is_some() && deferred.contains(key) {
            continue;
        }
        let changed = !concrete_storage_values_equivalent(before.get(key), after.get(key));
        anyhow::ensure!(
            !changed
                || actual.contains_key(key)
                || reset_evidence.is_some_and(|(keys, _, _, _)| keys.contains(key)),
            "FINAL_CHAIN_CONCRETE_STORAGE_ROW_MISSING:{boundary}:transaction={:?}:address={:?}:key={:?}:last_semantic={:?}:raw_reset={:?}",
            reset_evidence.map(|(_, transaction, _, _)| transaction),
            key.0,
            key.1,
            reset_evidence.and_then(|(_, _, changes, _)| changes.get(key)),
            reset_evidence.and_then(|(_, _, _, provenance)| provenance.get(&(
                key.0,
                rustaxa_types::concrete_state::ConcreteStorageKey(key.1)
            )))
        );
    }
    Ok(())
}

pub(super) fn validate_concrete_precompile_final_storage(
    before_rewards: &DposSnapshot,
    after_rewards: &DposSnapshot,
    extended_validator_active: bool,
    rows: &[FinalChainConcreteStorageProjection],
) -> Result<(), anyhow::Error> {
    let before = canonical_concrete_precompile_storage(before_rewards, extended_validator_active)?;
    let final_storage =
        canonical_concrete_precompile_storage(after_rewards, extended_validator_active)?;
    let actual = rows
        .iter()
        .map(|row| ((row.contract, row.key), row.value.as_slice()))
        .collect::<BTreeMap<_, _>>();
    for row in rows {
        if let Some(expected) = final_storage.get(&(row.contract, row.key)) {
            anyhow::ensure!(
                expected.iter().any(|candidate| candidate == &row.value),
                "FINAL_CHAIN_CONCRETE_FINAL_STORAGE_VALUE_MISMATCH: contract={:?} key={:?} before={:?} expected={expected:?} actual={:?}",
                row.contract,
                row.key,
                before.get(&(row.contract, row.key)),
                row.value
            );
        }
    }
    // The monotonic catalog was seeded at the paired concrete genesis root.
    // Some zero-valued live fields (for example pre-Aspen minted supply) are
    // indistinguishable in the compact Rust snapshot from never-written rows.
    // Existing final rows are checked above; only current-period transitions
    // are required below. Untouched historical rows cannot drift without
    // entering a per-transaction touched catalog, which is rejected unless it
    // is a canonical Rust transition.
    for key in before
        .keys()
        .chain(final_storage.keys())
        .collect::<BTreeSet<_>>()
    {
        let changed = !concrete_storage_values_equivalent(before.get(key), final_storage.get(key));
        if !changed {
            continue;
        }
        let value = actual
            .get(key)
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "FINAL_CHAIN_CONCRETE_FINAL_STORAGE_ROW_MISSING: contract={:?} key={:?} before={:?} expected={:?}",
                    key.0,
                    key.1,
                    before.get(key),
                    final_storage.get(key)
                )
            })?;
        if let Some(expected) = final_storage.get(key) {
            anyhow::ensure!(
                expected
                    .iter()
                    .any(|candidate| candidate.as_slice() == *value),
                "FINAL_CHAIN_CONCRETE_FINAL_STORAGE_VALUE_MISMATCH: contract={:?} key={:?} expected={expected:?} actual={value:?}",
                key.0,
                key.1
            );
        } else {
            anyhow::ensure!(
                value.is_empty(),
                "FINAL_CHAIN_CONCRETE_FINAL_STORAGE_TOMBSTONE_MISMATCH"
            );
        }
    }
    Ok(())
}
