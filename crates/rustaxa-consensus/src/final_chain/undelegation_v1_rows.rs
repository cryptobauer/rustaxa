//! Maintains V1 queue order and validates legacy pagination.

use super::*;

pub(super) fn create_undelegation(
    snapshot: &mut DposSnapshot,
    delegator: [u8; 20],
    validator: [u8; 20],
    amount: StoredDposTokenAmount,
    block: u64,
) -> Result<(), anyhow::Error> {
    let previous_count = if snapshot.total_stakes.contains_key(&validator) {
        Some(checked_dpos_undelegations_count_for_validator(
            snapshot, validator,
        )?)
    } else {
        None
    };
    snapshot
        .undelegations
        .entry(delegator)
        .or_default()
        .push(DposUndelegation {
            validator,
            amount,
            block,
        });
    if let Some(count) = previous_count {
        record_persisted_undelegations_count(snapshot, validator, count.wrapping_add(1));
    }
    Ok(())
}

pub(super) fn remove_undelegation(
    snapshot: &mut DposSnapshot,
    delegator: [u8; 20],
    validator: [u8; 20],
) -> Option<DposUndelegation> {
    let undelegations = snapshot.undelegations.get_mut(&delegator)?;
    let position = undelegations
        .iter()
        .position(|entry| entry.validator == validator)?;
    let entry = undelegations.swap_remove(position);
    if undelegations.is_empty() {
        snapshot.undelegations.remove(&delegator);
    }
    if let Some(count) = snapshot
        .retained_undelegation_counts
        .get(&validator)
        .copied()
    {
        record_persisted_undelegations_count(snapshot, validator, count.0.saturating_sub(1));
    }
    Some(entry)
}

pub(super) fn find_undelegation(
    snapshot: &DposSnapshot,
    delegator: [u8; 20],
    validator: [u8; 20],
) -> Option<&DposUndelegation> {
    snapshot
        .undelegations
        .get(&delegator)?
        .iter()
        .find(|entry| entry.validator == validator)
}

pub(super) fn dpos_undelegations_for_delegator(
    snapshot: &DposSnapshot,
    delegator: [u8; 20],
) -> Vec<&DposUndelegation> {
    snapshot
        .undelegations
        .get(&delegator)
        .map(|delegations| delegations.iter().collect())
        .unwrap_or_default()
}

/// Validates the Rust representation of the legacy V1 iterable map.
///
/// A healthy legacy map has at most one request for each validator and each
/// stored principal must fit the ABI `uint256`. Rust stores membership and the
/// request object together, so representable violations are hard snapshot
/// corruption rather than entries that may be silently filtered from a page.
pub(super) fn validate_dpos_undelegations_page(
    undelegations: &[&DposUndelegation],
) -> Result<(), anyhow::Error> {
    let mut validators = BTreeSet::new();
    for entry in undelegations {
        anyhow::ensure!(
            validators.insert(entry.validator),
            "DPoS V1 undelegation snapshot contains duplicate validator membership"
        );
        anyhow::ensure!(
            entry.amount.persisted_len() <= 32,
            "DPoS V1 undelegation amount exceeds uint256"
        );
    }
    Ok(())
}
