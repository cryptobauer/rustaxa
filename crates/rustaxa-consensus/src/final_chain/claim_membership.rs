//! Plans legacy claim gas from iterable delegation membership.

use super::*;

pub(super) fn dpos_vote_count(
    stake: &[u8],
    eligibility_balance_threshold: DposTokenAmount,
    vote_eligibility_balance_step: DposTokenAmount,
    validator_maximum_stake: DposTokenAmount,
) -> Result<u64, anyhow::Error> {
    let stake = u256_from_big_endian(stake);
    let eligibility_balance_threshold = eligibility_balance_threshold.as_u256();
    let vote_eligibility_balance_step = vote_eligibility_balance_step.as_u256();
    let validator_maximum_stake = validator_maximum_stake.as_u256();
    if !validator_maximum_stake.is_zero() && stake > validator_maximum_stake {
        anyhow::bail!("genesis DPoS validator stake exceeds maximum stake");
    }
    if vote_eligibility_balance_step.is_zero() || stake < eligibility_balance_threshold {
        return Ok(0);
    }

    let votes = stake / vote_eligibility_balance_step;
    if votes > U256::from(u64::MAX) {
        anyhow::bail!("genesis DPoS vote count does not fit into u64");
    }
    Ok(votes.as_u64())
}

pub(super) fn dpos_claim_all_rewards_item_count(
    snapshot: &DposSnapshot,
    delegator: [u8; 20],
    batch: Option<u32>,
) -> Result<u64, anyhow::Error> {
    let validator_count = snapshot
        .delegator_validators
        .get(&delegator)
        .map(|validators| validators.len())
        .unwrap_or(0);
    let validator_count = u64::try_from(validator_count)
        .map_err(|_| anyhow::anyhow!("DPoS delegator validator count does not fit into u64"))?;
    match batch {
        None => Ok(validator_count),
        Some(batch) => dpos_batch_items_count(
            validator_count,
            batch,
            DPOS_CLAIM_ALL_REWARDS_MAX_COUNT as u64,
        ),
    }
}

pub(super) fn update_dpos_claim_gas_snapshot(
    snapshot: &mut DposSnapshot,
    dpos_tx: &DposTransaction,
) -> Result<(), anyhow::Error> {
    match dpos_tx {
        DposTransaction::Register(registration) => {
            if !u256_from_big_endian(&registration.stake).is_zero() {
                add_delegator_validator(
                    &mut snapshot.delegator_validators,
                    registration.metadata.owner,
                    registration.validator,
                );
                snapshot
                    .delegations
                    .entry(registration.validator)
                    .or_default()
                    .insert(
                        registration.metadata.owner,
                        StoredDposTokenAmount::from_snapshot_bytes(
                            &registration.stake,
                            "claim gas registration stake",
                        )?,
                    );
            }
        }
        DposTransaction::Delegate {
            delegator,
            validator,
            amount,
        } => {
            add_delegator_validator(&mut snapshot.delegator_validators, *delegator, *validator);
            let current = snapshot
                .delegations
                .entry(*validator)
                .or_default()
                .get(delegator)
                .map(StoredDposTokenAmount::as_u256)
                .unwrap_or_default();
            let next = current
                .checked_add(u256_from_big_endian(amount))
                .ok_or_else(|| {
                    anyhow::anyhow!("claimAllRewards gas snapshot delegation overflow")
                })?;
            snapshot.delegations.entry(*validator).or_default().insert(
                *delegator,
                StoredDposTokenAmount::canonical_u256_after_mutation(next),
            );
        }
        DposTransaction::Undelegate {
            delegator,
            validator,
            amount,
        } => {
            update_dpos_claim_gas_snapshot_remove(snapshot, *delegator, *validator, amount)?;
            snapshot
                .undelegations
                .entry(*delegator)
                .or_default()
                .push(DposUndelegation {
                    validator: *validator,
                    amount: StoredDposTokenAmount::from_snapshot_bytes(
                        amount,
                        "claim gas V1 undelegation custody",
                    )?,
                    block: 0,
                });
        }
        DposTransaction::UndelegateV2 {
            delegator,
            validator,
            amount,
        } => {
            update_dpos_claim_gas_snapshot_remove(snapshot, *delegator, *validator, amount)?;
            create_undelegation_v2(
                snapshot,
                *delegator,
                *validator,
                StoredDposTokenAmount::from_snapshot_bytes(
                    amount,
                    "claim gas V2 undelegation custody",
                )?,
                0,
            )?;
        }
        DposTransaction::Redelegate {
            delegator,
            from,
            to,
            amount,
        } => {
            update_dpos_claim_gas_snapshot_remove(snapshot, *delegator, *from, amount)?;
            add_delegator_validator(&mut snapshot.delegator_validators, *delegator, *to);
            let current = snapshot
                .delegations
                .entry(*to)
                .or_default()
                .get(delegator)
                .map(StoredDposTokenAmount::as_u256)
                .unwrap_or_default();
            let next = current
                .checked_add(u256_from_big_endian(amount))
                .ok_or_else(|| {
                    anyhow::anyhow!("claimAllRewards gas snapshot redelegation overflow")
                })?;
            snapshot.delegations.entry(*to).or_default().insert(
                *delegator,
                StoredDposTokenAmount::canonical_u256_after_mutation(next),
            );
        }
        DposTransaction::ConfirmUndelegate {
            delegator,
            validator,
        } => {
            remove_undelegation(snapshot, *delegator, *validator);
        }
        DposTransaction::CancelUndelegate {
            delegator,
            validator,
        } => {
            if let Some(entry) = find_undelegation(snapshot, *delegator, *validator).cloned() {
                add_delegator_validator(&mut snapshot.delegator_validators, *delegator, *validator);
                let current = snapshot
                    .delegations
                    .entry(*validator)
                    .or_default()
                    .get(delegator)
                    .map(StoredDposTokenAmount::as_u256)
                    .unwrap_or_default();
                let restored = current.checked_add(entry.amount.as_u256()).ok_or_else(|| {
                    anyhow::anyhow!("claimAllRewards gas snapshot undelegation cancel overflow")
                })?;
                snapshot.delegations.entry(*validator).or_default().insert(
                    *delegator,
                    StoredDposTokenAmount::canonical_u256_after_mutation(restored),
                );
                remove_undelegation(snapshot, *delegator, *validator);
            }
        }
        DposTransaction::ConfirmUndelegateV2 {
            delegator,
            validator,
            id,
        } => {
            remove_undelegation_v2(snapshot, *delegator, *validator, *id);
        }
        DposTransaction::CancelUndelegateV2 {
            delegator,
            validator,
            id,
        } => {
            if let Some(entry) =
                find_undelegation_v2(snapshot, *delegator, *validator, *id).cloned()
            {
                add_delegator_validator(&mut snapshot.delegator_validators, *delegator, *validator);
                let current = snapshot
                    .delegations
                    .entry(*validator)
                    .or_default()
                    .get(delegator)
                    .map(StoredDposTokenAmount::as_u256)
                    .unwrap_or_default();
                snapshot.delegations.entry(*validator).or_default().insert(
                    *delegator,
                    StoredDposTokenAmount::canonical_u256_after_mutation(
                        current.checked_add(entry.amount.as_u256()).ok_or_else(|| {
                            anyhow::anyhow!(
                                "claimAllRewards gas snapshot V2 undelegation cancel overflow"
                            )
                        })?,
                    ),
                );
                remove_undelegation_v2(snapshot, *delegator, *validator, *id);
            }
        }
        DposTransaction::ClaimRewards { .. }
        | DposTransaction::ClaimCommissionRewards { .. }
        | DposTransaction::SetValidatorInfo { .. }
        | DposTransaction::SetCommission { .. }
        | DposTransaction::ClaimAllRewards { .. }
        | DposTransaction::IsValidatorEligible(_)
        | DposTransaction::GetTotalEligibleVotesCount
        | DposTransaction::GetValidatorEligibleVotesCount(_)
        | DposTransaction::GetValidator(_)
        | DposTransaction::GetTotalDelegation(_)
        | DposTransaction::GetValidators(_)
        | DposTransaction::GetValidatorsFor(_)
        | DposTransaction::GetUndelegations(_)
        | DposTransaction::GetUndelegationsV2(_)
        | DposTransaction::GetDelegations(_)
        | DposTransaction::GetUndelegationV2(_)
        | DposTransaction::PhalaenopsisEscrowTransfer
        | DposTransaction::MalformedMutation { .. }
        | DposTransaction::UnrecognizedInput
        | DposTransaction::MethodNotSupported => {}
    }
    Ok(())
}

/// Validates and returns the authoritative validator membership for one delegator.
///
/// Gas and value evaluation share this helper so both observe the same persisted
/// rows. The legacy iterable map cannot contain duplicate validators and every
/// member must have one principal row. Values wider than `uint256` are corrupt;
/// reverse-map rows absent from membership are intentionally not counted.
pub(super) fn dpos_total_delegation_membership(
    snapshot: &DposSnapshot,
    delegator: [u8; 20],
) -> Result<&[[u8; 20]], anyhow::Error> {
    anyhow::ensure!(
        snapshot.delegation_ledger_history_complete,
        "DPoS delegation ledger is incomplete; rebuild from schema seven or later"
    );
    let membership = snapshot
        .delegator_validators
        .get(&delegator)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let mut seen = BTreeSet::new();
    for validator in membership {
        anyhow::ensure!(
            seen.insert(*validator),
            "DPoS total delegation membership contains a duplicate validator"
        );
        let stake = snapshot
            .delegations
            .get(validator)
            .and_then(|delegations| delegations.get(&delegator))
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "DPoS total delegation membership references a missing principal row"
                )
            })?;
        anyhow::ensure!(
            stake.persisted_len() <= 32,
            "DPoS total delegation principal exceeds uint256"
        );
    }
    Ok(membership)
}

pub(super) fn dpos_total_delegation_storage_read_count(
    snapshot: &DposSnapshot,
    delegator: [u8; 20],
) -> Result<u64, anyhow::Error> {
    u64::try_from(dpos_total_delegation_membership(snapshot, delegator)?.len())
        .map_err(|_| anyhow::anyhow!("getTotalDelegation count does not fit into uint64"))
}

pub(super) fn dpos_delegations_storage_read_count(
    snapshot: &DposSnapshot,
    delegator: [u8; 20],
    batch: u32,
) -> Result<u64, anyhow::Error> {
    let count = u64::try_from(
        snapshot
            .delegator_validators
            .get(&delegator)
            .map(Vec::len)
            .unwrap_or_default(),
    )
    .map_err(|_| anyhow::anyhow!("getDelegations count does not fit into uint64"))?;
    dpos_batch_items_count(count, batch, DPOS_GET_DELEGATIONS_MAX_COUNT as u64)
}

pub(super) fn update_dpos_claim_gas_snapshot_remove(
    snapshot: &mut DposSnapshot,
    delegator: [u8; 20],
    validator: [u8; 20],
    amount: &[u8],
) -> Result<(), anyhow::Error> {
    let Some(delegations) = snapshot.delegations.get_mut(&validator) else {
        return Ok(());
    };
    let Some(current) = delegations
        .get(&delegator)
        .map(StoredDposTokenAmount::as_u256)
    else {
        return Ok(());
    };
    let remove = u256_from_big_endian(amount);
    if current <= remove {
        delegations.remove(&delegator);
        remove_delegator_validator(&mut snapshot.delegator_validators, delegator, validator);
    } else {
        delegations.insert(
            delegator,
            StoredDposTokenAmount::canonical_u256_after_mutation(current - remove),
        );
    }
    Ok(())
}

pub(super) fn dpos_batch_items_count(
    actual_count: u64,
    batch: u32,
    max_batch_items_count: u64,
) -> Result<u64, anyhow::Error> {
    if max_batch_items_count == 0 {
        anyhow::bail!("claimAllRewards max batch size must be greater than zero");
    }
    if actual_count == 0 {
        return Ok(1);
    }
    let batch_index = u64::from(batch);
    let start = batch_index
        .checked_mul(max_batch_items_count)
        .ok_or_else(|| anyhow::anyhow!("claimAllRewards batch start index overflow"))?;
    if start >= actual_count {
        return Ok(1);
    }
    Ok(max_batch_items_count.min(actual_count - start))
}

/// Returns the legacy pre-Aspen claim-all page end flag.
///
/// The old Solidity-compatible storage path performed both page-offset
/// operations as `uint32`, so wrapping is part of the historical ABI output.
/// Finalized native selection intentionally remains on the established widened
/// path until its replay consequences are audited separately.
pub(super) fn dpos_claim_all_rewards_batch_is_end(
    actual_count: usize,
    batch: u32,
) -> Result<bool, anyhow::Error> {
    let page_size = u32::try_from(DPOS_CLAIM_ALL_REWARDS_MAX_COUNT)
        .map_err(|_| anyhow::anyhow!("claimAllRewards page size does not fit into uint32"))?;
    let start_u32 = batch.wrapping_mul(page_size);
    let end_u32 = start_u32.wrapping_add(page_size);
    let actual_count_u64 = u64::try_from(actual_count)
        .map_err(|_| anyhow::anyhow!("claimAllRewards validator count does not fit into uint64"))?;
    let start_u64 = u64::from(start_u32);
    Ok(
        actual_count == 0
            || start_u64 >= actual_count_u64
            || actual_count_u64 <= u64::from(end_u32),
    )
}

pub(super) fn dpos_vdf_sortition_max_vote_count(
    genesis_dpos_config: &GenesisDposConfig,
) -> Result<u64, anyhow::Error> {
    let vote_eligibility_balance_step = genesis_dpos_config.vote_eligibility_balance_step.as_u256();
    let validator_maximum_stake = genesis_dpos_config.validator_maximum_stake.as_u256();
    if vote_eligibility_balance_step.is_zero() {
        anyhow::ensure!(
            validator_maximum_stake.is_zero(),
            "genesis DPoS VDF sortition vote step cannot be zero when maximum stake is nonzero"
        );
        return Ok(0);
    }

    let votes = validator_maximum_stake / vote_eligibility_balance_step;
    anyhow::ensure!(
        votes <= U256::from(u64::MAX),
        "genesis DPoS VDF sortition maximum vote count does not fit into u64"
    );
    Ok(votes.as_u64())
}
