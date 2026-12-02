//! Checks concrete storage canonicalization, tombstones, and iterable counters.

use super::*;

#[test]
fn concrete_storage_treats_absent_and_zero_rows_as_equivalent() {
    let zero = vec![Vec::new()];
    let nonzero = vec![vec![1]];

    assert!(concrete_storage_values_equivalent(Some(&zero), None));
    assert!(concrete_storage_values_equivalent(None, Some(&zero)));
    assert!(!concrete_storage_values_equivalent(Some(&nonzero), None));
}

#[test]
fn concrete_scalar_storage_keys_are_distinct() {
    let keys = (4_u8..=8)
        .map(|field| concrete_storage_key(&[&[field]]))
        .collect::<BTreeSet<_>>();
    assert_eq!(keys.len(), 5);
    let observed = [
        0xd3, 0x3e, 0x25, 0x80, 0x9f, 0xca, 0xa2, 0xb6, 0x90, 0x05, 0x67, 0x81, 0x28, 0x52, 0x53,
        0x9d, 0xa8, 0x55, 0x9d, 0xc8, 0xb7, 0x6a, 0x7c, 0xe3, 0xfc, 0x5d, 0xdd, 0x77, 0xe8, 0xd1,
        0x9a, 0x69,
    ];
    let field = (0_u8..=u8::MAX).find(|field| concrete_storage_key(&[&[*field]]) == observed);
    assert_eq!(field, Some(8));
}

#[test]
fn concrete_magnolia_validator_storage_preserves_embedded_rlp_shape() {
    let path = temp_db_path("cornus-validator-storage-shape");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let validator = [0x31; 20];
    let final_chain = new_final_chain_with_dpos(
        storage.clone(),
        vec![genesis_validator(validator, U256::from(10_000u64))],
        U256::from(1_000u64),
        U256::from(1_000u64),
        U256::from(30_000u64),
    );
    let snapshot = final_chain
        .dpos_snapshot_at_finalized_block(FinalChainBlockNumber::GENESIS)
        .unwrap();
    let canonical = canonical_concrete_precompile_storage(&snapshot, true).unwrap();
    let validator_key = concrete_storage_key(&[&[0, 0], &validator]);
    let encoded = &canonical[&(DPOS_CONTRACT_ADDRESS, validator_key)][0];
    let outer = rlp::Rlp::new(encoded);
    assert_eq!(outer.item_count().unwrap(), 2);
    assert_eq!(outer.at(0).unwrap().item_count().unwrap(), 4);
    assert_eq!(outer.val_at::<u16>(1).unwrap(), 0);

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn concrete_final_storage_rejects_mutated_active_dpos_value() {
    let path = temp_db_path("mutated-active-dpos-storage");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let final_chain = new_final_chain_with_dpos(
        storage.clone(),
        vec![genesis_validator([0x31; 20], U256::from(10_000u64))],
        U256::from(1_000u64),
        U256::from(1_000u64),
        U256::from(30_000u64),
    );
    let snapshot = final_chain
        .dpos_snapshot_at_finalized_block(FinalChainBlockNumber::GENESIS)
        .unwrap();
    let canonical = canonical_concrete_precompile_storage(&snapshot, true).unwrap();
    let mut rows = concrete_rows(&canonical);
    let vote_count_key = concrete_storage_key(&[&[4]]);
    rows.iter_mut()
        .find(|row| row.contract == DPOS_CONTRACT_ADDRESS && row.key == vote_count_key)
        .unwrap()
        .value = vec![0xff];

    let error =
        validate_concrete_precompile_final_storage(&snapshot, &snapshot, true, &rows).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("FINAL_CHAIN_CONCRETE_FINAL_STORAGE_VALUE_MISMATCH")
    );
    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn concrete_storage_transition_rejects_mutated_tombstone() {
    let path = temp_db_path("mutated-dpos-tombstone");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let final_chain = new_final_chain_with_dpos(
        storage.clone(),
        vec![],
        U256::one(),
        U256::one(),
        U256::one(),
    );
    let before = final_chain
        .dpos_snapshot_at_finalized_block(FinalChainBlockNumber::GENESIS)
        .unwrap();
    let mut after = before.clone();
    after.aspen_supply_state = AspenSupplyState::Migrated {
        total_supply: StoredDposTokenAmount::canonical_after_mutation(DposTokenAmount::from(
            U256::from(100u64),
        )),
        current_yield: AspenYield(7),
    };
    let before_storage = canonical_concrete_precompile_storage(&before, true).unwrap();
    let after_storage = canonical_concrete_precompile_storage(&after, true).unwrap();
    let keys = before_storage
        .keys()
        .chain(after_storage.keys())
        .copied()
        .collect::<BTreeSet<_>>();
    let mut rows = keys
        .into_iter()
        .filter_map(|(contract, key)| {
            let changed =
                before_storage.get(&(contract, key)) != after_storage.get(&(contract, key));
            changed.then(|| FinalChainConcreteStorageProjection {
                contract,
                key,
                value: after_storage
                    .get(&(contract, key))
                    .and_then(|values| values.first())
                    .cloned()
                    .unwrap_or_default(),
            })
        })
        .collect::<Vec<_>>();
    let minted_key = concrete_storage_key(&[&[6]]);
    rows.iter_mut()
        .find(|row| row.contract == DPOS_CONTRACT_ADDRESS && row.key == minted_key)
        .unwrap()
        .value = vec![1];

    let error =
        validate_concrete_precompile_storage_transition(&before, &after, true, &rows, "TEST")
            .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("FINAL_CHAIN_CONCRETE_STORAGE_TOMBSTONE_MISMATCH")
    );
    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn concrete_storage_transition_accepts_only_exact_removed_iterable_zero_count() {
    let path = temp_db_path("removed-iterable-zero-count");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let validator = [0x31; 20];
    let final_chain = new_final_chain_with_dpos(
        storage.clone(),
        vec![genesis_validator(validator, U256::from(10_000u64))],
        U256::from(1_000u64),
        U256::from(1_000u64),
        U256::from(30_000u64),
    );
    let before = final_chain
        .dpos_snapshot_at_finalized_block(FinalChainBlockNumber::GENESIS)
        .unwrap();
    // Cross the same persistence boundary as a period reopen. The current
    // snapshot schema must retain the live iterable identity before its
    // final member is removed in the following period.
    let before = decode_dpos_snapshot_rlp(&encode_dpos_snapshot_rlp(&before).unwrap()).unwrap();
    assert_eq!(before.delegator_validators[&validator], vec![validator]);

    let mut after = before.clone();
    after.delegator_validators.remove(&validator);
    after
        .delegations
        .get_mut(&validator)
        .unwrap()
        .remove(&validator);
    after
        .delegation_reward_cursors
        .get_mut(&validator)
        .unwrap()
        .remove(&validator);

    let before_storage = canonical_concrete_precompile_storage(&before, true).unwrap();
    let after_storage = canonical_concrete_precompile_storage(&after, true).unwrap();
    let mut rows = before_storage
        .keys()
        .chain(after_storage.keys())
        .copied()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .filter(|key| {
            !concrete_storage_values_equivalent(before_storage.get(key), after_storage.get(key))
        })
        .map(|(contract, key)| FinalChainConcreteStorageProjection {
            contract,
            key,
            value: after_storage
                .get(&(contract, key))
                .and_then(|values| values.first())
                .cloned()
                .unwrap_or_default(),
        })
        .collect::<Vec<_>>();
    let count_key = concrete_storage_key(&[&[2, 1], &validator, &[1]]);
    let count = rows
        .iter_mut()
        .find(|row| row.contract == DPOS_CONTRACT_ADDRESS && row.key == count_key)
        .unwrap();
    assert!(count.value.is_empty());
    count.value = vec![0; 4];

    validate_concrete_precompile_storage_transition(&before, &after, true, &rows, "TEST").unwrap();

    for invalid in [vec![0; 3], vec![1, 0, 0, 0]] {
        let mut invalid_rows = rows.clone();
        invalid_rows
            .iter_mut()
            .find(|row| row.key == count_key)
            .unwrap()
            .value = invalid;
        let error = validate_concrete_precompile_storage_transition(
            &before,
            &after,
            true,
            &invalid_rows,
            "TEST",
        )
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("FINAL_CHAIN_CONCRETE_STORAGE_TOMBSTONE_MISMATCH")
        );
    }

    let delegation_key = concrete_storage_key(&[&[2, 0], &validator, &validator]);
    let mut unrelated_zero = rows.clone();
    unrelated_zero
        .iter_mut()
        .find(|row| row.key == delegation_key)
        .unwrap()
        .value = vec![0; 4];
    let error = validate_concrete_precompile_storage_transition(
        &before,
        &after,
        true,
        &unrelated_zero,
        "TEST",
    )
    .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("FINAL_CHAIN_CONCRETE_STORAGE_TOMBSTONE_MISMATCH")
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn concrete_iterable_count_keys_cover_all_persisted_dpos_families() {
    let path = temp_db_path("iterable-count-key-families");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let final_chain = new_final_chain_with_dpos(
        storage.clone(),
        vec![],
        U256::one(),
        U256::one(),
        U256::one(),
    );
    let mut snapshot = final_chain
        .dpos_snapshot_at_finalized_block(FinalChainBlockNumber::GENESIS)
        .unwrap();
    let delegator = [0x41; 20];
    let validator = [0x42; 20];
    snapshot
        .delegator_validators
        .insert(delegator, vec![validator]);
    snapshot.undelegations.insert(
        delegator,
        vec![DposUndelegation {
            validator,
            amount: StoredDposTokenAmount::default(),
            block: 1,
        }],
    );
    snapshot.undelegations_v2.insert(
        delegator,
        vec![DposValidatorUndelegationsV2 {
            validator,
            entries: vec![DposUndelegationV2Entry {
                id: 1,
                amount: StoredDposTokenAmount::default(),
                block: 1,
            }],
        }],
    );

    let keys = canonical_concrete_iterable_count_keys(&snapshot);
    for prefix in [vec![2, 1], vec![3, 1], vec![3, 2]] {
        assert!(keys.contains(&(
            DPOS_CONTRACT_ADDRESS,
            concrete_storage_key(&[&prefix, &delegator, &[1]]),
        )));
    }
    assert!(keys.contains(&(
        DPOS_CONTRACT_ADDRESS,
        concrete_storage_key(&[&[3, 3], &delegator, &validator, &[1]]),
    )));
    assert!(keys.contains(&(
        DPOS_CONTRACT_ADDRESS,
        concrete_storage_key(&[&[0, 5], &[1]]),
    )));
    assert!(!keys.contains(&(DPOS_CONTRACT_ADDRESS, [0xa5; 32])));

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}
