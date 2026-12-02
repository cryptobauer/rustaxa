//! Decodes address-keyed rows and validated DPoS snapshot field values.

use super::*;

pub(super) fn decode_delegations_map(rlp: &Rlp<'_>) -> Result<DposDelegations, anyhow::Error> {
    let mut map = BTreeMap::new();
    for item in rlp.iter() {
        if item.item_count()? != 2 {
            anyhow::bail!("DPoS snapshot delegations entry must contain exactly two items");
        }
        let validator = decode_address(&item.at(0)?, "delegations validator")?;
        let mut delegations = BTreeMap::new();
        for delegation in item.at(1)?.iter() {
            if delegation.item_count()? != 2 {
                anyhow::bail!("DPoS snapshot delegation item must contain exactly two items");
            }
            let delegator = decode_address(&delegation.at(0)?, "delegator address")?;
            let amount = StoredDposTokenAmount::from_snapshot_bytes(
                delegation.at(1)?.data()?,
                "delegation principal",
            )?;
            anyhow::ensure!(
                delegations.insert(delegator, amount).is_none(),
                "FINAL_CHAIN_DPOS_PRINCIPAL_DUPLICATE_DELEGATOR"
            );
        }
        anyhow::ensure!(
            map.insert(validator, delegations).is_none(),
            "FINAL_CHAIN_DPOS_PRINCIPAL_DUPLICATE_VALIDATOR"
        );
    }
    Ok(map)
}

pub(super) fn decode_stored_dpos_token_amount_map(
    rlp: &Rlp<'_>,
    field: &str,
) -> Result<DposPrincipalRows, anyhow::Error> {
    let mut map = BTreeMap::new();
    for item in rlp.iter() {
        anyhow::ensure!(
            item.item_count()? == 2,
            "DPoS snapshot {field} entry must contain exactly two items"
        );
        let address = decode_address(&item.at(0)?, field)?;
        let amount = StoredDposTokenAmount::from_snapshot_bytes(item.at(1)?.data()?, field)?;
        anyhow::ensure!(
            map.insert(address, amount).is_none(),
            "FINAL_CHAIN_DPOS_STORED_AMOUNT_DUPLICATE_KEY: field={field}"
        );
    }
    Ok(map)
}

pub(super) fn decode_reward_index_map(
    rlp: &Rlp<'_>,
    field: &str,
) -> Result<DposRewardIndexRows, anyhow::Error> {
    let mut map = BTreeMap::new();
    for item in rlp.iter() {
        anyhow::ensure!(
            item.item_count()? == 2,
            "DPoS snapshot {field} entry must contain exactly two items"
        );
        let address = decode_address(&item.at(0)?, field)?;
        map.insert(
            address,
            StoredDposRewardIndex::from_snapshot_bytes(item.at(1)?.data()?),
        );
    }
    Ok(map)
}

pub(super) fn decode_nested_reward_index_map(
    rlp: &Rlp<'_>,
    field: &str,
) -> Result<DposDelegationRewardCursors, anyhow::Error> {
    let mut map = BTreeMap::new();
    for item in rlp.iter() {
        anyhow::ensure!(
            item.item_count()? == 2,
            "DPoS snapshot {field} entry must contain exactly two items"
        );
        let outer = decode_address(&item.at(0)?, field)?;
        let mut values = BTreeMap::new();
        for entry in item.at(1)?.iter() {
            anyhow::ensure!(
                entry.item_count()? == 2,
                "DPoS snapshot {field} item must contain exactly two items"
            );
            values.insert(
                decode_address(&entry.at(0)?, field)?,
                StoredDposRewardIndex::from_snapshot_bytes(entry.at(1)?.data()?),
            );
        }
        map.insert(outer, values);
    }
    Ok(map)
}

pub(super) fn decode_undelegations_v2_map(
    rlp: &Rlp<'_>,
) -> Result<DposUndelegationsV2, anyhow::Error> {
    let mut map = BTreeMap::new();
    for item in rlp.iter() {
        if item.item_count()? != 2 {
            anyhow::bail!("DPoS V2 undelegation delegator entry must contain exactly two items");
        }
        let delegator = decode_address(&item.at(0)?, "V2 undelegation delegator")?;
        let mut validator_groups = Vec::new();
        for validator_item in item.at(1)?.iter() {
            if validator_item.item_count()? != 2 {
                anyhow::bail!(
                    "DPoS V2 undelegation validator entry must contain exactly two items"
                );
            }
            let validator = decode_address(&validator_item.at(0)?, "V2 undelegation validator")?;
            let mut entries = Vec::new();
            for entry_item in validator_item.at(1)?.iter() {
                if entry_item.item_count()? != 3 {
                    anyhow::bail!("DPoS V2 undelegation item must contain exactly three items");
                }
                entries.push(DposUndelegationV2Entry {
                    id: entry_item.val_at(0)?,
                    amount: StoredDposTokenAmount::from_snapshot_bytes(
                        entry_item.at(1)?.data()?,
                        "V2 undelegation custody",
                    )?,
                    block: entry_item.val_at(2)?,
                });
            }
            validator_groups.push(DposValidatorUndelegationsV2 { validator, entries });
        }
        anyhow::ensure!(
            map.insert(delegator, validator_groups).is_none(),
            "DPoS V2 undelegation snapshot contains duplicate delegator"
        );
    }
    Ok(map)
}

pub(super) fn decode_undelegations_map(rlp: &Rlp<'_>) -> Result<DposUndelegations, anyhow::Error> {
    let mut map = BTreeMap::new();
    for item in rlp.iter() {
        if item.item_count()? != 2 {
            anyhow::bail!("DPoS undelegation delegator entry must contain exactly two items");
        }
        let delegator = decode_address(&item.at(0)?, "V1 undelegation delegator")?;
        let mut entries = Vec::new();
        for entry_item in item.at(1)?.iter() {
            if entry_item.item_count()? != 3 {
                anyhow::bail!("DPoS undelegation item must contain exactly three items");
            }
            entries.push(DposUndelegation {
                validator: decode_address(&entry_item.at(0)?, "V1 undelegation validator")?,
                amount: StoredDposTokenAmount::from_snapshot_bytes(
                    entry_item.at(1)?.data()?,
                    "V1 undelegation custody",
                )?,
                block: entry_item.val_at(2)?,
            });
        }
        anyhow::ensure!(
            map.insert(delegator, entries).is_none(),
            "DPoS V1 undelegation snapshot contains duplicate delegator"
        );
    }
    Ok(map)
}

pub(super) fn decode_address_u64_map(
    rlp: &Rlp<'_>,
    field: &str,
) -> Result<BTreeMap<[u8; 20], u64>, anyhow::Error> {
    let mut map = BTreeMap::new();
    for item in rlp.iter() {
        if item.item_count()? != 2 {
            anyhow::bail!("DPoS snapshot {field} entry must contain exactly two items");
        }
        map.insert(decode_address(&item.at(0)?, field)?, item.val_at(1)?);
    }
    Ok(map)
}

pub(super) fn decode_fixed_hash_set(
    rlp: &Rlp<'_>,
    field: &str,
) -> Result<BTreeSet<[u8; 32]>, anyhow::Error> {
    rlp.iter()
        .map(|item| decode_fixed_hash(&item, field))
        .collect()
}

pub(super) fn decode_delegator_validators_map(
    rlp: &Rlp<'_>,
) -> Result<DposDelegatorValidators, anyhow::Error> {
    let mut map = BTreeMap::new();
    for item in rlp.iter() {
        if item.item_count()? != 2 {
            anyhow::bail!(
                "DPoS snapshot delegator validators entry must contain exactly two items"
            );
        }
        let delegator = decode_address(&item.at(0)?, "delegator validators delegator")?;
        let validators = item
            .at(1)?
            .iter()
            .map(|validator| decode_address(&validator, "delegator validator address"))
            .collect::<Result<Vec<_>>>()?;
        map.insert(delegator, validators);
    }
    Ok(map)
}

pub(super) fn decode_address_fixed_hash_map(
    rlp: &Rlp<'_>,
    field: &str,
) -> Result<BTreeMap<[u8; 20], [u8; 32]>, anyhow::Error> {
    let mut map = BTreeMap::new();
    for item in rlp.iter() {
        if item.item_count()? != 2 {
            anyhow::bail!("DPoS snapshot {field} entry must contain exactly two items");
        }
        map.insert(
            decode_address(&item.at(0)?, field)?,
            decode_fixed_hash(&item.at(1)?, field)?,
        );
    }
    Ok(map)
}

pub(super) fn decode_validator_metadata_map(
    rlp: &Rlp<'_>,
) -> Result<BTreeMap<[u8; 20], DposValidatorMetadata>, anyhow::Error> {
    let mut map = BTreeMap::new();
    for item in rlp.iter() {
        let item_count = item.item_count()?;
        if item_count != 5 && item_count != 6 {
            anyhow::bail!("DPoS snapshot metadata entry must contain exactly five or six items");
        }
        map.insert(
            decode_address(&item.at(0)?, "validator metadata address")?,
            DposValidatorMetadata {
                owner: decode_address(&item.at(1)?, "validator metadata owner")?,
                commission: item.val_at(2)?,
                last_commission_change: if item_count >= 6 { item.val_at(3)? } else { 0 },
                description: item.val_at(if item_count >= 6 { 4 } else { 3 })?,
                endpoint: item.val_at(if item_count >= 6 { 5 } else { 4 })?,
            },
        );
    }
    Ok(map)
}

pub(super) fn decode_address_vec(
    rlp: &Rlp<'_>,
    field: &str,
) -> Result<Vec<[u8; 20]>, anyhow::Error> {
    rlp.iter()
        .map(|item| decode_address(&item, field))
        .collect()
}

pub(super) fn decode_vote_count_map(
    rlp: &Rlp<'_>,
) -> Result<BTreeMap<[u8; 20], u64>, anyhow::Error> {
    let mut map = BTreeMap::new();
    for item in rlp.iter() {
        if item.item_count()? != 2 {
            anyhow::bail!("DPoS snapshot vote-count entry must contain exactly two items");
        }
        map.insert(
            decode_address(&item.at(0)?, "vote-count address")?,
            item.val_at(1)?,
        );
    }
    Ok(map)
}

pub(super) fn decode_address(rlp: &Rlp<'_>, field: &str) -> Result<[u8; 20], anyhow::Error> {
    let bytes: Vec<u8> = rlp.as_val()?;
    if bytes.len() != 20 {
        anyhow::bail!(
            "invalid snapshot {field} size: expected 20, got {}",
            bytes.len()
        );
    }
    let mut address = [0u8; 20];
    address.copy_from_slice(&bytes);
    Ok(address)
}

pub(super) fn decode_fixed_hash(rlp: &Rlp<'_>, field: &str) -> Result<[u8; 32], anyhow::Error> {
    let bytes: Vec<u8> = rlp.as_val()?;
    if bytes.len() != 32 {
        anyhow::bail!(
            "invalid snapshot {field} size: expected 32, got {}",
            bytes.len()
        );
    }
    let mut hash = [0u8; 32];
    hash.copy_from_slice(&bytes);
    Ok(hash)
}
