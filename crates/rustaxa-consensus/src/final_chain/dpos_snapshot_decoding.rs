//! Decodes DPoS snapshots and validates the recovered principal ledger.

use super::*;

pub(super) fn decode_aspen_supply_state(
    minted_tokens: Vec<u8>,
    total_supply: Vec<u8>,
    current_yield: u64,
) -> Result<AspenSupplyState, anyhow::Error> {
    let minted_tokens = if minted_tokens.is_empty() {
        None
    } else {
        Some(StoredDposTokenAmount::from_snapshot_bytes(
            &minted_tokens,
            "Aspen minted token counter",
        )?)
    };
    let total_supply = if total_supply.is_empty() {
        None
    } else {
        Some(StoredDposTokenAmount::from_snapshot_bytes(
            &total_supply,
            "Aspen total supply",
        )?)
    };
    match (minted_tokens, total_supply) {
        (Some(_), Some(_)) => {
            anyhow::bail!("FINAL_CHAIN_DPOS_ASPEN_SUPPLY_STATE_CONFLICT");
        }
        (Some(minted_tokens), None) => {
            anyhow::ensure!(
                current_yield == 0,
                "FINAL_CHAIN_DPOS_ASPEN_YIELD_WITHOUT_SUPPLY"
            );
            Ok(AspenSupplyState::Unmigrated { minted_tokens })
        }
        (None, Some(total_supply)) => {
            anyhow::ensure!(
                !total_supply.is_zero(),
                "FINAL_CHAIN_DPOS_ASPEN_ZERO_TOTAL_SUPPLY"
            );
            Ok(AspenSupplyState::Migrated {
                total_supply,
                current_yield: AspenYield(current_yield),
            })
        }
        (None, None) => {
            anyhow::ensure!(
                current_yield == 0,
                "FINAL_CHAIN_DPOS_ASPEN_YIELD_WITHOUT_SUPPLY"
            );
            Ok(AspenSupplyState::Unmigrated {
                minted_tokens: StoredDposTokenAmount::default(),
            })
        }
    }
}

pub(super) fn decode_dpos_snapshot_rlp(raw: &[u8]) -> Result<DposSnapshot, anyhow::Error> {
    let rlp = Rlp::new(raw);
    let outer = rlp.payload_info()?;
    anyhow::ensure!(
        rlp.is_list() && outer.total() == raw.len(),
        "FINAL_CHAIN_DPOS_RLP_OUTER_FRAMING"
    );
    // RLP iteration stops silently on a malformed child. Prove full coverage
    // before using item_count to select an older schema.
    let mut consumed = 0_usize;
    for child in rlp.iter() {
        let child_raw = child.as_raw();
        anyhow::ensure!(
            !child_raw.is_empty() && child.payload_info()?.total() == child_raw.len(),
            "FINAL_CHAIN_DPOS_RLP_CHILD_FRAMING"
        );
        consumed = consumed
            .checked_add(child_raw.len())
            .ok_or_else(|| anyhow::anyhow!("FINAL_CHAIN_DPOS_RLP_CHILD_LENGTH_OVERFLOW"))?;
    }
    anyhow::ensure!(
        consumed == outer.value_len,
        "FINAL_CHAIN_DPOS_RLP_INCOMPLETE_CHILDREN"
    );
    let item_count = rlp.item_count()?;
    if item_count != 5
        && item_count != 6
        && item_count != 7
        && item_count != 9
        && item_count != 11
        && item_count != 14
        && item_count != 15
        && item_count != 17
        && item_count != 20
        && item_count != 21
        && item_count != 22
        && item_count != 23
        && item_count != 24
        && item_count != 25
        && item_count != 26
    {
        anyhow::bail!(
            "DPoS snapshot RLP must contain exactly five, six, seven, nine, eleven, fourteen, fifteen, seventeen, twenty, twenty-one, twenty-two, twenty-three, twenty-four, twenty-five, or twenty-six items"
        );
    }
    let total_stakes = decode_stored_dpos_token_amount_map(&rlp.at(0)?, "total stake")?;
    let commission_rewards =
        decode_stored_dpos_token_amount_map(&rlp.at(1)?, "commission rewards")?;
    let validator_metadata = decode_validator_metadata_map(&rlp.at(2)?)?;
    let (vrf_keys, vote_counts, total_vote_count, delegations) = if item_count >= 6 {
        (
            decode_address_fixed_hash_map(&rlp.at(3)?, "VRF key")?,
            decode_vote_count_map(&rlp.at(4)?)?,
            rlp.val_at(5)?,
            if item_count >= 7 {
                decode_delegations_map(&rlp.at(6)?)?
            } else {
                synthesize_self_delegations(&total_stakes)
            },
        )
    } else {
        (
            BTreeMap::new(),
            decode_vote_count_map(&rlp.at(3)?)?,
            rlp.val_at(4)?,
            synthesize_self_delegations(&total_stakes),
        )
    };
    let delegator_rewards = if item_count >= 9 {
        decode_stored_dpos_token_amount_map(&rlp.at(7)?, "delegator rewards")?
    } else {
        BTreeMap::new()
    };
    let minted_tokens = if item_count >= 9 {
        rlp.at(8)?.data()?.to_vec()
    } else {
        Vec::new()
    };
    let (total_supply, current_yield) = if item_count >= 11 {
        (rlp.at(9)?.data()?.to_vec(), rlp.val_at(10)?)
    } else {
        (Vec::new(), 0)
    };
    let migrated_zero_marker =
        item_count == 26 && total_supply.len() == 32 && total_supply.iter().all(|byte| *byte == 0);
    let aspen_supply_state = if migrated_zero_marker {
        anyhow::ensure!(
            minted_tokens.is_empty() && current_yield == 0,
            "FINAL_CHAIN_DPOS_ASPEN_ZERO_SUPPLY_MARKER_CONFLICT"
        );
        // Do not establish migration until the full schema26 authority below
        // has been validated. Ambiguous old empty supply remains unmigrated.
        AspenSupplyState::Unmigrated {
            minted_tokens: StoredDposTokenAmount::default(),
        }
    } else {
        decode_aspen_supply_state(minted_tokens, total_supply, current_yield)?
    };
    let validator_reward_per_stake = if item_count >= 14 {
        decode_reward_index_map(&rlp.at(11)?, "validator reward per stake")?
    } else {
        BTreeMap::new()
    };
    let delegation_reward_cursors = if item_count >= 14 {
        decode_nested_reward_index_map(&rlp.at(12)?, "delegation reward cursor")?
    } else {
        synthesize_empty_delegation_cursors(&delegations)
    };
    let delegator_validators = if item_count >= 14 {
        decode_delegator_validators_map(&rlp.at(13)?)?
    } else {
        delegator_validators_from_delegations(&delegations)
    };
    let validator_order = if item_count >= 15 {
        decode_address_vec(&rlp.at(14)?, "validator order")?
    } else {
        total_stakes.keys().copied().collect()
    };
    let undelegations_v2 = if item_count >= 17 {
        decode_undelegations_v2_map(&rlp.at(15)?)?
    } else {
        BTreeMap::new()
    };
    let undelegation_v2_last_ids = if item_count >= 17 {
        decode_address_u64_map(&rlp.at(16)?, "undelegation V2 last id")?
    } else {
        BTreeMap::new()
    };
    let undelegations = if item_count >= 21 {
        decode_undelegations_map(&rlp.at(20)?)?
    } else {
        BTreeMap::new()
    };
    let (redelegate_same_validator_history_complete, redelegate_same_validator_corruption) =
        if item_count >= 22 {
            let marker_state = rlp.at(21)?;
            if marker_state.item_count()? != 2 {
                anyhow::bail!(
                    "same-validator redelegation marker state must contain exactly two items"
                );
            }
            (
                marker_state.val_at(0)?,
                decode_address_vec(&marker_state.at(1)?, "same-validator redelegation marker")?
                    .into_iter()
                    .collect(),
            )
        } else {
            (false, BTreeSet::new())
        };
    // Schemas five and six only retained aggregate validator stake, so their
    // synthesized self-delegations cannot answer per-delegator principal reads.
    // Schema twenty-three persists this provenance across subsequent restarts.
    let delegation_ledger_history_complete = if item_count >= 23 {
        rlp.val_at(22)?
    } else {
        item_count >= 7
    };
    let reward_reference_graph = if item_count >= 24 {
        decode_dpos_reward_graph(rlp.at(23)?.data()?)?
    } else {
        DposRewardGraph::incomplete()
    };
    let slashing_jail_blocks = if item_count >= 20 {
        decode_address_u64_map(&rlp.at(17)?, "slashing jail block")?
    } else {
        BTreeMap::new()
    };
    let slashing_jailed_validators = if item_count >= 20 {
        decode_address_vec(&rlp.at(18)?, "slashing jailed validator")?
    } else {
        Vec::new()
    };
    let slashing_double_voting_proofs = if item_count >= 20 {
        decode_fixed_hash_set(&rlp.at(19)?, "slashing double voting proof")?
    } else {
        BTreeSet::new()
    };
    let retained_undelegation_counts = if item_count >= 25 {
        anyhow::ensure!(
            rlp.payload_info()?.total() == raw.len(),
            "DPoS counter snapshot trailing bytes"
        );
        let rows = rlp.at(24)?;
        anyhow::ensure!(
            rows.is_list() && (item_count == 26 || rows.item_count()? != 0),
            "DPoS empty counter extension"
        );
        let mut values = BTreeMap::new();
        let mut previous = None;
        for row in rows.iter() {
            anyhow::ensure!(
                row.is_list() && row.item_count()? == 2,
                "DPoS counter row shape"
            );
            let address = decode_address(&row.at(0)?, "retained validator count")?;
            anyhow::ensure!(
                previous.is_none_or(|prior| prior < address),
                "DPoS counter rows duplicate or unordered"
            );
            // u16 decoding rejects over-width and noncanonical integer values.
            let value: u16 = row.val_at(1)?;
            values.insert(address, StoredUndelegationCounter(value));
            previous = Some(address);
        }
        values
    } else {
        // Old schemas never acquire inferred persisted-counter provenance.
        BTreeMap::new()
    };
    let validator_row_authority = if item_count == 26 {
        let shape = rlp.at(25)?;
        anyhow::ensure!(
            shape.is_list() && shape.item_count()? == 3,
            "DPoS row authority shape"
        );
        anyhow::ensure!(
            shape.val_at::<u8>(0)? == 1 && shape.val_at::<bool>(1)?,
            "DPoS row authority version/completeness"
        );
        let rows = shape.at(2)?;
        anyhow::ensure!(rows.is_list(), "DPoS row authority rows");
        let mut result = BTreeMap::new();
        let mut previous = None;
        for row in rows.iter() {
            anyhow::ensure!(
                row.is_list() && row.item_count()? == 2,
                "DPoS row shape entry"
            );
            let address = decode_address(&row.at(0)?, "validator row shape")?;
            anyhow::ensure!(
                previous.is_none_or(|prior| prior < address),
                "DPoS row shapes duplicate/unordered"
            );
            let shape = match row.val_at::<u8>(1)? {
                0 => ValidatorRowShape::LegacyV1,
                1 => ValidatorRowShape::Extended,
                _ => anyhow::bail!("DPoS row shape tag"),
            };
            result.insert(address, shape);
            previous = Some(address);
        }
        ValidatorRowAuthority::Complete(result)
    } else {
        ValidatorRowAuthority::CompatibilityOnly
    };
    let mut snapshot = DposSnapshot {
        total_stakes,
        commission_rewards,
        delegator_rewards,
        validator_metadata,
        vrf_keys,
        vote_counts,
        total_vote_count,
        delegations,
        validator_order,
        delegator_validators,
        delegation_ledger_history_complete,
        delegation_reward_cursors,
        validator_reward_per_stake,
        aspen_supply_state,
        retained_undelegation_counts,
        validator_row_authority,
        undelegations_v2,
        undelegation_v2_last_ids,
        undelegations,
        slashing_jail_blocks,
        slashing_jailed_validators,
        slashing_double_voting_proofs,
        reward_reference_graph,
        redelegate_same_validator_history_complete,
        redelegate_same_validator_corruption,
    };
    validate_dpos_principal_ledger(&snapshot)?;
    validate_retained_undelegation_counts(&snapshot)?;
    validate_validator_row_authority(&snapshot)?;
    if migrated_zero_marker {
        snapshot.aspen_supply_state = AspenSupplyState::Migrated {
            total_supply: StoredDposTokenAmount::canonical_u256_after_mutation(U256::zero()),
            current_yield: AspenYield::default(),
        };
    }
    if item_count == 26 {
        anyhow::ensure!(
            encode_dpos_snapshot_rlp(&snapshot)? == raw,
            "DPoS row authority noncanonical encoding"
        );
    }
    Ok(snapshot)
}

/// Validates persisted aggregate/principal relationships before publication.
///
/// Schemas without a complete principal ledger and validators explicitly
/// marked by the historical same-validator redelegation policy retain their
/// established replay/rebuild behavior. Every other delegation row must have
/// a validator aggregate, and each checked principal sum must equal it.
pub(super) fn validate_dpos_principal_ledger(snapshot: &DposSnapshot) -> Result<(), anyhow::Error> {
    for undelegations in snapshot.undelegations.values() {
        validate_dpos_undelegations_page(&undelegations.iter().collect::<Vec<_>>())?;
    }
    for delegator in snapshot.undelegations_v2.keys() {
        validate_dpos_undelegations_v2_page(snapshot, *delegator)?;
    }
    for validator in snapshot.delegations.keys() {
        anyhow::ensure!(
            snapshot.total_stakes.contains_key(validator),
            "FINAL_CHAIN_DPOS_PRINCIPAL_ORPHAN_VALIDATOR"
        );
    }
    if !snapshot.delegation_ledger_history_complete
        || !snapshot.redelegate_same_validator_history_complete
    {
        return Ok(());
    }
    for (validator, aggregate) in &snapshot.total_stakes {
        if snapshot
            .redelegate_same_validator_corruption
            .contains(validator)
        {
            continue;
        }
        let principal = snapshot
            .delegations
            .get(validator)
            .into_iter()
            .flat_map(|rows| rows.values())
            .try_fold(DposTokenAmount::zero(), |total, amount| {
                total
                    .checked_add(amount.amount())
                    .ok_or_else(|| anyhow::anyhow!("FINAL_CHAIN_DPOS_PRINCIPAL_SUM_OVERFLOW"))
            })?;
        anyhow::ensure!(
            principal == aggregate.amount(),
            "FINAL_CHAIN_DPOS_PRINCIPAL_AGGREGATE_MISMATCH"
        );
    }
    Ok(())
}
