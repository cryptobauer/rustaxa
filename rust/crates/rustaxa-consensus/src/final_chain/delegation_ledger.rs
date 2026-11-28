//! Maintains delegator and validator membership and account deletion facts.

use super::*;

pub(super) fn synthesize_self_delegations(total_stakes: &DposPrincipalRows) -> DposDelegations {
    total_stakes
        .iter()
        .map(|(validator, stake)| {
            let mut delegations = BTreeMap::new();
            delegations.insert(*validator, stake.clone());
            (*validator, delegations)
        })
        .collect()
}

pub(super) fn synthesize_empty_delegation_cursors(
    delegations: &DposDelegations,
) -> DposDelegationRewardCursors {
    delegations
        .iter()
        .map(|(validator, delegators)| {
            (
                *validator,
                delegators
                    .keys()
                    .map(|delegator| (*delegator, StoredDposRewardIndex::default()))
                    .collect::<BTreeMap<_, _>>(),
            )
        })
        .collect()
}

pub(super) fn delegator_validators_from_delegations(
    delegations: &DposDelegations,
) -> DposDelegatorValidators {
    let mut map = BTreeMap::new();
    for (validator, validator_delegations) in delegations {
        for delegator in validator_delegations.keys() {
            add_delegator_validator(&mut map, *delegator, *validator);
        }
    }
    map
}

pub(super) fn delegator_validators_from_delegations_with_order(
    delegations: &DposDelegations,
    validator_order: &[[u8; 20]],
) -> DposDelegatorValidators {
    let mut map = BTreeMap::new();
    let mut seen = BTreeSet::new();
    for validator in validator_order {
        if let Some(delegators) = delegations.get(validator) {
            seen.insert(*validator);
            for delegator in delegators.keys() {
                add_delegator_validator(&mut map, *delegator, *validator);
            }
        }
    }
    for (validator, validator_delegations) in delegations {
        if seen.insert(*validator) {
            for delegator in validator_delegations.keys() {
                add_delegator_validator(&mut map, *delegator, *validator);
            }
        }
    }
    map
}

pub(super) fn add_delegator_validator(
    map: &mut DposDelegatorValidators,
    delegator: [u8; 20],
    validator: [u8; 20],
) {
    let validators = map.entry(delegator).or_default();
    if !validators.contains(&validator) {
        validators.push(validator);
    }
}

pub(super) fn remove_delegator_validator(
    map: &mut DposDelegatorValidators,
    delegator: [u8; 20],
    validator: [u8; 20],
) {
    let Some(validators) = map.get_mut(&delegator) else {
        return;
    };
    if let Some(position) = validators
        .iter()
        .position(|existing| *existing == validator)
    {
        validators.swap_remove(position);
    }
    if validators.is_empty() {
        map.remove(&delegator);
    }
}

/// Removes every validator-owned row represented by the Rust DPoS snapshot.
///
/// The caller must establish the legacy deletion predicate first: zero total
/// stake, zero commission rewards, and, at Magnolia or later, no pending V1 or
/// V2 undelegations. Pending undelegation objects themselves are deliberately
/// retained because pre-Magnolia confirmation remains valid after a validator
/// has been deleted.
pub(super) fn remove_dpos_validator(
    snapshot: &mut DposSnapshot,
    validator: [u8; 20],
    force_current_node_delete: bool,
) -> Result<(), anyhow::Error> {
    let stake = snapshot
        .total_stakes
        .get(&validator)
        .map(StoredDposTokenAmount::as_u256)
        .unwrap_or_default();
    let commission_rewards = snapshot
        .commission_rewards
        .get(&validator)
        .map(StoredDposTokenAmount::as_u256)
        .unwrap_or_default();
    anyhow::ensure!(
        stake.is_zero() && commission_rewards.is_zero(),
        "DPoS validator deletion requires zero stake and commission rewards"
    );

    let vote_count = snapshot
        .vote_counts
        .get(&validator)
        .copied()
        .unwrap_or_default();
    let total_vote_count = snapshot
        .total_vote_count
        .checked_sub(vote_count)
        .ok_or_else(|| anyhow::anyhow!("DPoS validator deletion vote count underflow"))?;
    anyhow::ensure!(
        snapshot
            .delegations
            .get(&validator)
            .is_none_or(BTreeMap::is_empty)
            && snapshot
                .delegation_reward_cursors
                .get(&validator)
                .is_none_or(BTreeMap::is_empty),
        "DPoS validator deletion found live delegation references"
    );
    let mut reward_reference_graph = snapshot.reward_reference_graph.clone();
    if force_current_node_delete {
        reward_reference_graph.force_delete_validator_head(&validator)?;
    } else {
        reward_reference_graph.delete_validator_head(&validator)?;
    }
    snapshot.total_vote_count = total_vote_count;
    snapshot.vote_counts.remove(&validator);
    snapshot.reward_reference_graph = reward_reference_graph;
    if let Some(delegations) = snapshot.delegations.remove(&validator) {
        for delegator in delegations.keys().copied().collect::<Vec<_>>() {
            remove_delegator_validator(&mut snapshot.delegator_validators, delegator, validator);
        }
    }
    snapshot.retained_undelegation_counts.remove(&validator);
    if let ValidatorRowAuthority::Complete(rows) = &mut snapshot.validator_row_authority {
        rows.remove(&validator);
    }
    snapshot.total_stakes.remove(&validator);
    snapshot.commission_rewards.remove(&validator);
    snapshot.delegator_rewards.remove(&validator);
    snapshot.validator_metadata.remove(&validator);
    snapshot.vrf_keys.remove(&validator);
    snapshot.delegation_reward_cursors.remove(&validator);
    snapshot.validator_reward_per_stake.remove(&validator);
    if let Some(position) = snapshot
        .validator_order
        .iter()
        .position(|address| *address == validator)
    {
        // Legacy IterableMap removal moves the final address into the deleted
        // slot, so this order change is consensus-visible through paged reads.
        snapshot.validator_order.swap_remove(position);
    }
    snapshot
        .redelegate_same_validator_corruption
        .remove(&validator);
    Ok(())
}
