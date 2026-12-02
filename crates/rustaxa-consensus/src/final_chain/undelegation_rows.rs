//! Maintains ordered V1 and V2 undelegations and retained per-validator counters.

use super::*;

pub(super) fn queue_undelegations_count(snapshot: &DposSnapshot, validator: [u8; 20]) -> usize {
    let v1 = snapshot
        .undelegations
        .values()
        .flat_map(|entries| entries.iter())
        .filter(|entry| entry.validator == validator)
        .count();
    let v2: usize = snapshot
        .undelegations_v2
        .values()
        .flat_map(|groups| groups.iter())
        .filter(|group| group.validator == validator)
        .map(|group| group.entries.len())
        .sum();
    v1 + v2
}

pub(super) fn dpos_undelegations_count_for_validator(
    snapshot: &DposSnapshot,
    validator: [u8; 20],
) -> u16 {
    if matches!(&snapshot.validator_row_authority, ValidatorRowAuthority::Complete(rows) if rows.get(&validator) == Some(&ValidatorRowShape::LegacyV1))
    {
        return 0;
    }
    snapshot
        .retained_undelegation_counts
        .get(&validator)
        .map(|count| count.0)
        .unwrap_or_else(|| {
            u16::try_from(queue_undelegations_count(snapshot, validator)).unwrap_or(u16::MAX)
        })
}

pub(super) fn checked_dpos_undelegations_count_for_validator(
    snapshot: &DposSnapshot,
    validator: [u8; 20],
) -> Result<u16> {
    if checked_validator_row_shape(snapshot, validator)? == Some(ValidatorRowShape::LegacyV1) {
        anyhow::ensure!(
            !snapshot
                .retained_undelegation_counts
                .contains_key(&validator),
            "DPoS legacy row has counter override"
        );
        return Ok(0);
    }
    if let Some(count) = snapshot.retained_undelegation_counts.get(&validator) {
        return Ok(count.0);
    }
    u16::try_from(queue_undelegations_count(snapshot, validator)).map_err(|_| {
        anyhow::anyhow!("DPoS queue count exceeds uint16 without persisted-counter provenance")
    })
}

pub(super) fn record_persisted_undelegations_count(
    snapshot: &mut DposSnapshot,
    validator: [u8; 20],
    value: u16,
) {
    if matches!(&snapshot.validator_row_authority, ValidatorRowAuthority::Complete(rows) if rows.get(&validator) == Some(&ValidatorRowShape::LegacyV1))
    {
        snapshot.retained_undelegation_counts.remove(&validator);
        return;
    }
    if usize::from(value) == queue_undelegations_count(snapshot, validator) {
        snapshot.retained_undelegation_counts.remove(&validator);
    } else {
        snapshot
            .retained_undelegation_counts
            .insert(validator, StoredUndelegationCounter(value));
    }
}

pub(super) fn set_persisted_undelegations_count(
    snapshot: &mut DposSnapshot,
    validator: [u8; 20],
    value: u16,
) -> Result<()> {
    anyhow::ensure!(
        snapshot.total_stakes.contains_key(&validator),
        "DPoS counter orphan validator"
    );
    anyhow::ensure!(
        checked_validator_row_shape(snapshot, validator)? != Some(ValidatorRowShape::LegacyV1)
            || value == 0,
        "DPoS nonzero counter on legacy row"
    );
    record_persisted_undelegations_count(snapshot, validator, value);
    Ok(())
}

pub(super) fn validate_retained_undelegation_counts(snapshot: &DposSnapshot) -> Result<()> {
    for (validator, count) in &snapshot.retained_undelegation_counts {
        anyhow::ensure!(
            snapshot.total_stakes.contains_key(validator),
            "DPoS counter orphan validator"
        );
        anyhow::ensure!(
            usize::from(count.0) != queue_undelegations_count(snapshot, *validator),
            "DPoS redundant counter override"
        );
    }
    Ok(())
}

pub(super) fn dpos_undelegations_storage_read_count(
    snapshot: &DposSnapshot,
    delegator: [u8; 20],
    batch: u32,
) -> Result<u64, anyhow::Error> {
    let undelegations = dpos_undelegations_for_delegator(snapshot, delegator);
    validate_dpos_undelegations_page(&undelegations)?;
    let count = u64::try_from(undelegations.len())?;
    dpos_batch_items_count(count, batch, DPOS_GET_UNDELEGATIONS_MAX_COUNT as u64)
}

pub(super) fn create_undelegation_v2(
    snapshot: &mut DposSnapshot,
    delegator: [u8; 20],
    validator: [u8; 20],
    amount: StoredDposTokenAmount,
    block: u64,
) -> Result<u64, anyhow::Error> {
    let previous_count = if snapshot.total_stakes.contains_key(&validator) {
        Some(checked_dpos_undelegations_count_for_validator(
            snapshot, validator,
        )?)
    } else {
        None
    };
    let id = snapshot
        .undelegation_v2_last_ids
        .get(&delegator)
        .copied()
        .unwrap_or_default()
        .checked_add(1)
        .ok_or_else(|| anyhow::anyhow!("DPoS undelegation V2 id overflow"))?;
    snapshot.undelegation_v2_last_ids.insert(delegator, id);
    let validators = snapshot.undelegations_v2.entry(delegator).or_default();
    if let Some(group) = validators
        .iter_mut()
        .find(|group| group.validator == validator)
    {
        group
            .entries
            .push(DposUndelegationV2Entry { id, amount, block });
    } else {
        validators.push(DposValidatorUndelegationsV2 {
            validator,
            entries: vec![DposUndelegationV2Entry { id, amount, block }],
        });
    }
    if let Some(count) = previous_count {
        record_persisted_undelegations_count(snapshot, validator, count.wrapping_add(1));
    }
    Ok(id)
}

pub(super) fn remove_undelegation_v2(
    snapshot: &mut DposSnapshot,
    delegator: [u8; 20],
    validator: [u8; 20],
    id: u64,
) -> bool {
    let Some(validators) = snapshot.undelegations_v2.get_mut(&delegator) else {
        return false;
    };
    let Some(validator_position) = validators
        .iter()
        .position(|group| group.validator == validator)
    else {
        return false;
    };
    let group = &mut validators[validator_position];
    let Some(entry_position) = group.entries.iter().position(|entry| entry.id == id) else {
        return false;
    };
    group.entries.swap_remove(entry_position);
    if group.entries.is_empty() {
        validators.swap_remove(validator_position);
    }
    if validators.is_empty() {
        snapshot.undelegations_v2.remove(&delegator);
    }
    if let Some(count) = snapshot
        .retained_undelegation_counts
        .get(&validator)
        .copied()
    {
        record_persisted_undelegations_count(snapshot, validator, count.0.saturating_sub(1));
    }
    true
}

pub(super) fn cleanup_slashing_jailed_validators(
    snapshot: &mut DposSnapshot,
    block_number: FinalChainBlockNumber,
) {
    snapshot.slashing_jailed_validators.retain(|validator| {
        snapshot
            .slashing_jail_blocks
            .get(validator)
            .is_some_and(|jail_block| *jail_block > block_number.as_u64())
    });
}

pub(super) fn find_undelegation_v2(
    snapshot: &DposSnapshot,
    delegator: [u8; 20],
    validator: [u8; 20],
    id: u64,
) -> Option<&DposUndelegationV2Entry> {
    snapshot
        .undelegations_v2
        .get(&delegator)?
        .iter()
        .find(|group| group.validator == validator)?
        .entries
        .iter()
        .find(|entry| entry.id == id)
}

pub(super) fn dpos_undelegations_v2_for_delegator(
    snapshot: &DposSnapshot,
    delegator: [u8; 20],
) -> Vec<([u8; 20], &DposUndelegationV2Entry)> {
    snapshot
        .undelegations_v2
        .get(&delegator)
        .map(|validators| {
            validators
                .iter()
                .flat_map(|group| group.entries.iter().map(|entry| (group.validator, entry)))
                .collect()
        })
        .unwrap_or_default()
}

/// Validates the nested iterable-map invariants used by V2 page traversal.
///
/// Validator groups and request IDs are unique, groups are never retained
/// empty, and every principal fits the ABI `uint256`. Violations cannot arise
/// through the supported lifecycle and therefore surface as hard snapshot
/// corruption rather than changing gas, ordering, or the `end` flag.
pub(super) fn validate_dpos_undelegations_v2_page(
    snapshot: &DposSnapshot,
    delegator: [u8; 20],
) -> Result<(), anyhow::Error> {
    let Some(groups) = snapshot.undelegations_v2.get(&delegator) else {
        return Ok(());
    };
    let mut validators = BTreeSet::new();
    let mut ids = BTreeSet::new();
    for group in groups {
        anyhow::ensure!(
            validators.insert(group.validator),
            "DPoS V2 undelegation snapshot contains duplicate validator group"
        );
        anyhow::ensure!(
            !group.entries.is_empty(),
            "DPoS V2 undelegation snapshot contains empty validator group"
        );
        for entry in &group.entries {
            anyhow::ensure!(
                ids.insert(entry.id),
                "DPoS V2 undelegation snapshot contains duplicate request ID"
            );
            anyhow::ensure!(
                entry.amount.persisted_len() <= 32,
                "DPoS V2 undelegation amount exceeds uint256"
            );
        }
    }
    Ok(())
}

pub(super) fn dpos_undelegations_v2_storage_read_count(
    snapshot: &DposSnapshot,
    delegator: [u8; 20],
    batch: u32,
) -> Result<u64, anyhow::Error> {
    validate_dpos_undelegations_v2_page(snapshot, delegator)?;
    let mut to_skip = u64::from(batch)
        .checked_mul(DPOS_GET_UNDELEGATIONS_MAX_COUNT as u64)
        .ok_or_else(|| anyhow::anyhow!("getUndelegationsV2 batch offset overflow"))?;
    let mut reads = 0u64;
    let mut processed = 0u64;
    let Some(validators) = snapshot.undelegations_v2.get(&delegator) else {
        return Ok(0);
    };
    for group in validators {
        reads = reads
            .checked_add(2)
            .ok_or_else(|| anyhow::anyhow!("getUndelegationsV2 read count overflow"))?;
        let undelegations_count = group.entries.len() as u64;
        if undelegations_count <= to_skip {
            to_skip -= undelegations_count;
            continue;
        }
        let remaining_page = (DPOS_GET_UNDELEGATIONS_MAX_COUNT as u64)
            .checked_sub(processed)
            .ok_or_else(|| anyhow::anyhow!("getUndelegationsV2 processed count overflow"))?;
        let left = undelegations_count - to_skip;
        let to_process = left.min(remaining_page);
        processed = processed
            .checked_add(to_process)
            .ok_or_else(|| anyhow::anyhow!("getUndelegationsV2 processed count overflow"))?;
        reads =
            reads
                .checked_add(to_process.checked_mul(2).ok_or_else(|| {
                    anyhow::anyhow!("getUndelegationsV2 item read count overflow")
                })?)
                .ok_or_else(|| anyhow::anyhow!("getUndelegationsV2 read count overflow"))?;
        to_skip = 0;
        if processed == DPOS_GET_UNDELEGATIONS_MAX_COUNT as u64 {
            break;
        }
    }
    Ok(reads)
}
