//! Projects native DPoS and slashing rows into canonical concrete storage.

use super::*;

/// Reconstructs every live DPoS/slashing raw row represented by a native
/// snapshot. Historical removed iterable-map prefixes are intentionally not
/// synthesized: their preimages are absent from the compact snapshot and the
/// paired prior concrete root remains their byte-exact committed baseline.
/// Current-period transition validation below nevertheless binds every create,
/// update, and deletion (including empty tombstones) before publication.
pub(super) fn canonical_concrete_precompile_storage(
    snapshot: &DposSnapshot,
    extended_validator_active: bool,
) -> Result<ConcreteRawStorageMap, anyhow::Error> {
    validate_validator_row_authority(snapshot)?;
    validate_retained_undelegation_counts(snapshot)?;
    let mut storage = ConcreteRawStorageMap::new();

    insert_concrete_iterable_map(
        &mut storage,
        &[0, 5],
        &snapshot
            .validator_order
            .iter()
            .map(|address| address.to_vec())
            .collect::<Vec<_>>(),
    );

    for validator in &snapshot.validator_order {
        let stake = snapshot
            .total_stakes
            .get(validator)
            .map(StoredDposTokenAmount::as_u256)
            .unwrap_or_default();
        let metadata = snapshot.validator_metadata.get(validator).ok_or_else(|| {
            anyhow::anyhow!("FINAL_CHAIN_CONCRETE_DPOS_VALIDATOR_METADATA_MISSING")
        })?;
        let last_updated = snapshot
            .reward_reference_graph
            .read_validator_head(validator)?;
        let undelegations_count =
            checked_dpos_undelegations_count_for_validator(snapshot, *validator)?;

        let encode_validator = |extended: bool| {
            let mut legacy = rlp::RlpStream::new_list(4);
            legacy.append(&stake);
            legacy.append(&metadata.commission);
            legacy.append(&metadata.last_commission_change);
            legacy.append(&last_updated);
            let legacy = legacy.out().to_vec();
            if !extended {
                return legacy;
            }
            // Go's post-Cornus `Validator` embeds `*ValidatorV1`; its RLP is
            // therefore `[validator_v1, undelegations_count]`, not a flattened
            // five-field list.
            let mut extended = rlp::RlpStream::new_list(2);
            extended.append_raw(&legacy, 1);
            extended.append(&undelegations_count);
            extended.out().to_vec()
        };
        let validator_key = concrete_storage_key(&[&[0, 0], validator]);
        insert_concrete_storage_value(
            &mut storage,
            DPOS_CONTRACT_ADDRESS,
            validator_key,
            encode_persisted_validator_row(snapshot, *validator, extended_validator_active)?,
        );
        // A validator untouched since before Magnolia may legitimately retain
        // the four-field representation when its extended count is zero.
        if matches!(
            snapshot.validator_row_authority,
            ValidatorRowAuthority::CompatibilityOnly
        ) && extended_validator_active
            && undelegations_count == 0
            && !snapshot
                .retained_undelegation_counts
                .contains_key(validator)
        {
            insert_concrete_storage_value(
                &mut storage,
                DPOS_CONTRACT_ADDRESS,
                validator_key,
                encode_validator(false),
            );
        }

        let mut info = rlp::RlpStream::new_list(2);
        info.append(&metadata.description.as_slice());
        info.append(&metadata.endpoint.as_slice());
        insert_concrete_storage_value(
            &mut storage,
            DPOS_CONTRACT_ADDRESS,
            concrete_storage_key(&[&[0, 1], validator]),
            info.out().to_vec(),
        );

        let mut rewards = rlp::RlpStream::new_list(2);
        rewards.append(
            &snapshot
                .delegator_rewards
                .get(validator)
                .map(StoredDposTokenAmount::as_u256)
                .unwrap_or_default(),
        );
        rewards.append(
            &snapshot
                .commission_rewards
                .get(validator)
                .map(StoredDposTokenAmount::as_u256)
                .unwrap_or_default(),
        );
        insert_concrete_storage_value(
            &mut storage,
            DPOS_CONTRACT_ADDRESS,
            concrete_storage_key(&[&[0, 2], validator]),
            rewards.out().to_vec(),
        );
        insert_concrete_storage_value(
            &mut storage,
            DPOS_CONTRACT_ADDRESS,
            concrete_storage_key(&[&[0, 3], validator]),
            metadata.owner.to_vec(),
        );
        insert_concrete_storage_value(
            &mut storage,
            DPOS_CONTRACT_ADDRESS,
            concrete_storage_key(&[&[0, 4], validator]),
            snapshot
                .vrf_keys
                .get(validator)
                .ok_or_else(|| anyhow::anyhow!("FINAL_CHAIN_CONCRETE_DPOS_VRF_KEY_MISSING"))?
                .to_vec(),
        );
    }

    for (validator, delegations) in &snapshot.delegations {
        for (delegator, stake) in delegations {
            let last_updated = snapshot
                .reward_reference_graph
                .read_cursor(validator, delegator)?;
            let mut delegation = rlp::RlpStream::new_list(2);
            delegation.append(&stake.as_u256());
            delegation.append(&last_updated);
            insert_concrete_storage_value(
                &mut storage,
                DPOS_CONTRACT_ADDRESS,
                concrete_storage_key(&[&[2, 0], validator, delegator]),
                delegation.out().to_vec(),
            );
        }
    }
    for (delegator, validators) in &snapshot.delegator_validators {
        let mut prefix = vec![2, 1];
        prefix.extend_from_slice(delegator);
        insert_concrete_iterable_map(
            &mut storage,
            &prefix,
            &validators
                .iter()
                .map(|validator| validator.to_vec())
                .collect::<Vec<_>>(),
        );
    }

    for (delegator, entries) in &snapshot.undelegations {
        let mut validators = Vec::with_capacity(entries.len());
        for entry in entries {
            validators.push(entry.validator.to_vec());
            let mut undelegation = rlp::RlpStream::new_list(2);
            undelegation.append(&entry.amount.as_u256());
            undelegation.append(&entry.block);
            insert_concrete_storage_value(
                &mut storage,
                DPOS_CONTRACT_ADDRESS,
                concrete_storage_key(&[&[3, 0], &entry.validator, delegator]),
                undelegation.out().to_vec(),
            );
        }
        let mut prefix = vec![3, 1];
        prefix.extend_from_slice(delegator);
        insert_concrete_iterable_map(&mut storage, &prefix, &validators);
    }

    for (delegator, validators) in &snapshot.undelegations_v2 {
        let mut validator_items = Vec::with_capacity(validators.len());
        for validator_entries in validators {
            validator_items.push(validator_entries.validator.to_vec());
            let mut id_items = Vec::with_capacity(validator_entries.entries.len());
            for entry in &validator_entries.entries {
                let id = entry.id.to_le_bytes();
                id_items.push(id.to_vec());
                // Go embeds UndelegationV1 as a struct field. Its raw V2
                // row is [[amount, block], id], not a flattened three-item list.
                let mut undelegation = rlp::RlpStream::new_list(2);
                undelegation.begin_list(2);
                undelegation.append(&entry.amount.as_u256());
                undelegation.append(&entry.block);
                undelegation.append(&entry.id);
                insert_concrete_storage_value(
                    &mut storage,
                    DPOS_CONTRACT_ADDRESS,
                    concrete_storage_key(&[&[3, 0], delegator, &validator_entries.validator, &id]),
                    undelegation.out().to_vec(),
                );
            }
            let mut ids_prefix = vec![3, 3];
            ids_prefix.extend_from_slice(delegator);
            ids_prefix.extend_from_slice(&validator_entries.validator);
            insert_concrete_iterable_map(&mut storage, &ids_prefix, &id_items);
        }
        let mut validators_prefix = vec![3, 2];
        validators_prefix.extend_from_slice(delegator);
        insert_concrete_iterable_map(&mut storage, &validators_prefix, &validator_items);
    }
    for (delegator, id) in &snapshot.undelegation_v2_last_ids {
        insert_concrete_storage_value(
            &mut storage,
            DPOS_CONTRACT_ADDRESS,
            concrete_storage_key(&[&[3, 4], delegator]),
            id.to_le_bytes().to_vec(),
        );
    }

    for (key, node) in snapshot.reward_reference_graph.live_nodes()? {
        let mut state = rlp::RlpStream::new_list(2);
        state.append(&node.reward_per_stake.to_canonical_bytes().as_slice());
        state.append(&node.count);
        let block = concrete_bigint_u64_bytes(key.block);
        insert_concrete_storage_value(
            &mut storage,
            DPOS_CONTRACT_ADDRESS,
            concrete_storage_key(&[&[1], &key.validator, &block]),
            state.out().to_vec(),
        );
    }

    insert_concrete_storage_value(
        &mut storage,
        DPOS_CONTRACT_ADDRESS,
        concrete_storage_key(&[&[4]]),
        concrete_compact_u64(snapshot.total_vote_count),
    );
    insert_concrete_storage_value(
        &mut storage,
        DPOS_CONTRACT_ADDRESS,
        concrete_storage_key(&[&[5]]),
        concrete_u256_bytes(total_staked_amount(snapshot)?),
    );
    match &snapshot.aspen_supply_state {
        AspenSupplyState::Unmigrated { minted_tokens } => {
            insert_concrete_storage_value(
                &mut storage,
                DPOS_CONTRACT_ADDRESS,
                concrete_storage_key(&[&[6]]),
                concrete_u256_bytes(minted_tokens.as_u256()),
            );
        }
        AspenSupplyState::Migrated {
            total_supply,
            current_yield,
        } => {
            insert_concrete_storage_value(
                &mut storage,
                DPOS_CONTRACT_ADDRESS,
                concrete_storage_key(&[&[7]]),
                concrete_u256_bytes(total_supply.as_u256()),
            );
            insert_concrete_storage_value(
                &mut storage,
                DPOS_CONTRACT_ADDRESS,
                concrete_storage_key(&[&[8]]),
                concrete_rlp_u64(current_yield.as_u64()),
            );
        }
    }

    for (validator, jail_block) in &snapshot.slashing_jail_blocks {
        insert_concrete_storage_value(
            &mut storage,
            SLASHING_CONTRACT_ADDRESS,
            concrete_storage_key(&[&[0], validator]),
            concrete_rlp_u64(*jail_block),
        );
    }
    let mut jailed = rlp::RlpStream::new_list(snapshot.slashing_jailed_validators.len());
    for validator in &snapshot.slashing_jailed_validators {
        jailed.append(&validator.as_slice());
    }
    let mut jailed_key = [0_u8; 32];
    jailed_key[31] = 2;
    insert_concrete_storage_value(
        &mut storage,
        SLASHING_CONTRACT_ADDRESS,
        jailed_key,
        jailed.out().to_vec(),
    );
    for proof_key in &snapshot.slashing_double_voting_proofs {
        insert_concrete_storage_value(&mut storage, SLASHING_CONTRACT_ADDRESS, *proof_key, vec![1]);
    }

    Ok(storage)
}
