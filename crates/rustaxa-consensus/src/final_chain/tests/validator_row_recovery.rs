use super::*;

#[test]
fn validator_row_shape_genesis_reopen_preserves26_and_old24_never_mints_authority() {
    for validators in [
        Vec::new(),
        vec![genesis_validator([0x22; 20], U256::from(10_000))],
    ] {
        let path = temp_db_path("validator-row-shape-genesis");
        let (native, header) = {
            let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
            let chain = new_final_chain(
                storage.clone(),
                1_000_000,
                0,
                Vec::new(),
                validators.clone(),
            );
            let snapshot = chain.dpos_snapshot_at_finalized_block(0.into()).unwrap();
            assert!(snapshot.has_complete_validator_shapes());
            let bytes = storage.final_chain().dpos_snapshot_raw(0).unwrap().unwrap();
            assert_eq!(Rlp::new(&bytes).item_count().unwrap(), 26);
            (
                snapshot,
                storage.final_chain().block_header_raw(0).unwrap().unwrap(),
            )
        };
        {
            let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
            let chain = new_final_chain(
                storage.clone(),
                1_000_000,
                0,
                Vec::new(),
                validators.clone(),
            );
            assert_eq!(
                chain.dpos_snapshot_at_finalized_block(0.into()).unwrap(),
                native
            );
            let mut old = native.clone();
            old.validator_row_authority = ValidatorRowAuthority::CompatibilityOnly;
            let old = encode_dpos_snapshot_rlp(&old).unwrap();
            // Explicit old-schema fixture, not imported execution authority.
            storage
                .final_chain()
                .write_block_header_with_snapshots(
                    0,
                    H256::zero(),
                    &header,
                    &[0xc0],
                    Some(&old),
                    None,
                )
                .unwrap();
        }
        {
            let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
            let before = storage.final_chain().dpos_snapshot_raw(0).unwrap();
            let chain = new_final_chain(
                storage.clone(),
                1_000_000,
                0,
                Vec::new(),
                validators.clone(),
            );
            assert_eq!(
                chain
                    .dpos_snapshot_at_finalized_block(0.into())
                    .unwrap()
                    .validator_row_authority,
                ValidatorRowAuthority::CompatibilityOnly
            );
            assert_eq!(storage.final_chain().dpos_snapshot_raw(0).unwrap(), before);
            storage
                .final_chain()
                .write_block_header_with_snapshots(
                    0,
                    H256::zero(),
                    &header,
                    &[0xc0],
                    Some(&[0xff]),
                    None,
                )
                .unwrap();
        }
        {
            let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
            assert!(
                FinalChain::new(
                    storage.clone(),
                    1_000_000.into(),
                    0,
                    Vec::new(),
                    validators,
                    GenesisDposConfig::default()
                )
                .is_err()
            );
            assert_eq!(
                storage.final_chain().dpos_snapshot_raw(0).unwrap(),
                Some(vec![0xff])
            );
            assert_eq!(
                storage.final_chain().block_header_raw(0).unwrap(),
                Some(header)
            );
        }
        std::fs::remove_dir_all(path).unwrap();
    }
    // An old header without CF1 has no shape authority to recover or backfill.
    let source = temp_db_path("validator-row-shape-genesis-old-source");
    let header = {
        let storage = Arc::new(Storage::new(Config::new(source.clone())).unwrap());
        let _chain = new_final_chain(storage.clone(), 1_000_000, 0, Vec::new(), Vec::new());
        storage.final_chain().block_header_raw(0).unwrap().unwrap()
    };
    let old = temp_db_path("validator-row-shape-genesis-old-empty");
    {
        let storage = Arc::new(Storage::new(Config::new(old.clone())).unwrap());
        storage
            .final_chain()
            .write_block_header(0, H256::zero(), &header, &[0xc0])
            .unwrap();
        let chain = new_final_chain(storage.clone(), 1_000_000, 0, Vec::new(), Vec::new());
        assert!(
            !chain
                .dpos_snapshot_at_finalized_block(0.into())
                .unwrap()
                .has_complete_validator_shapes()
        );
        assert!(
            storage
                .final_chain()
                .dpos_snapshot_raw(0)
                .unwrap()
                .is_none()
        );
    }
    std::fs::remove_dir_all(source).unwrap();
    std::fs::remove_dir_all(old).unwrap();
}

#[test]
fn validator_row_shape_shared_kernels_preserve_no_write_then_upgrade_on_modify() {
    let path = temp_db_path("validator-row-shape-kernels");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let mut chain = new_final_chain(storage.clone(), 1_000_000, 0, Vec::new(), Vec::new());
    chain.rewards_config.magnolia_period = 2.into();
    chain.ficus_activation_period = 3.into();
    chain.dpos_minimum_deposit = U256::zero().into();
    // The imported 10_000-token fixture requires a nonzero stake ceiling.
    chain.dpos_validator_maximum_stake = U256::from(1_000_000).into();
    chain.dpos_delegation_locking_period = 1;
    let mut snapshot = shape_fixture(ValidatorRowShape::LegacyV1);
    let validator = [0x22; 20];
    let delegator = [0x11; 20];
    snapshot.undelegations.clear();
    snapshot.undelegations_v2.clear();
    snapshot
        .delegator_rewards
        .insert(validator, StoredDposTokenAmount::default());
    let mut accounts = HashMap::from([
        (
            DPOS_CONTRACT_ADDRESS,
            Account {
                nonce: FinalChainNonce::zero(),
                balance: rustaxa_types::FinalChainAccountBalance::new_account(U256::from(
                    1_000_000,
                )),
                ..empty_account()
            },
        ),
        (
            delegator,
            Account {
                nonce: FinalChainNonce::zero(),
                balance: rustaxa_types::FinalChainAccountBalance::new_account(U256::from(
                    1_000_000,
                )),
                ..empty_account()
            },
        ),
    ]);
    assert_eq!(
        chain
            .apply_dpos_undelegate(
                &mut snapshot,
                &mut accounts,
                delegator,
                validator,
                U256::from(1).to_big_endian().to_vec(),
                1.into()
            )
            .unwrap()
            .status_code,
        1
    );
    assert_eq!(
        checked_dpos_undelegations_count_for_validator(&snapshot, validator).unwrap(),
        0
    );
    assert_eq!(
        checked_validator_row_shape(&snapshot, validator).unwrap(),
        Some(ValidatorRowShape::LegacyV1)
    );
    chain
        .advance_reward_reference_graph_block(&mut snapshot, 2.into())
        .unwrap();
    let at_b = snapshot.clone();
    assert_eq!(
        chain
            .apply_dpos_confirm_undelegate(
                &mut snapshot,
                &mut accounts,
                delegator,
                validator,
                2.into()
            )
            .unwrap()
            .status_code,
        1
    );
    assert_eq!(
        checked_validator_row_shape(&snapshot, validator).unwrap(),
        Some(ValidatorRowShape::LegacyV1)
    );
    assert!(snapshot.retained_undelegation_counts.is_empty());
    chain.ficus_activation_period = 2.into();
    let mut written = at_b;
    assert_eq!(
        chain
            .apply_dpos_confirm_undelegate(
                &mut written,
                &mut accounts,
                delegator,
                validator,
                2.into()
            )
            .unwrap()
            .status_code,
        1
    );
    assert_eq!(
        checked_validator_row_shape(&written, validator).unwrap(),
        Some(ValidatorRowShape::Extended)
    );
    assert_eq!(
        checked_dpos_undelegations_count_for_validator(&written, validator).unwrap(),
        0
    );
    assert_eq!(
        chain
            .apply_dpos_delegate(
                &mut snapshot,
                &mut accounts,
                delegator,
                validator,
                U256::from(1).to_big_endian().to_vec()
            )
            .unwrap()
            .status_code,
        1
    );
    assert_eq!(
        checked_validator_row_shape(&snapshot, validator).unwrap(),
        Some(ValidatorRowShape::Extended)
    );
    assert_eq!(
        decode_dpos_snapshot_rlp(&encode_dpos_snapshot_rlp(&snapshot).unwrap()).unwrap(),
        snapshot
    );
    drop(chain);
    drop(storage);
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn retained_counter_codec_keeps_frozen_schema24_bytes_and_old_defaults() {
    let snapshot = sample_dpos_snapshot_with_undelegations();
    let golden = encode_pre_counter_schema24_golden(&snapshot).unwrap();
    assert_eq!(encode_dpos_snapshot_rlp(&snapshot).unwrap(), golden);
    for count in [5, 6, 7, 9, 11, 14, 15, 17, 20, 21, 22, 23, 24] {
        let bytes = if count <= 6 {
            encode_legacy_dpos_snapshot_before_delegation_ledger(&snapshot, count == 6)
        } else {
            let original = Rlp::new(&golden);
            let mut old = RlpStream::new_list(count);
            for index in 0..count {
                old.append_raw(original.at(index).unwrap().as_raw(), 1);
            }
            old.out().to_vec()
        };
        let decoded = decode_dpos_snapshot_rlp(&bytes).unwrap();
        assert!(decoded.retained_undelegation_counts.is_empty());
    }
}

#[test]
fn retained_counter_codec_rejects_orphans_duplicates_width_order_and_redundancy() {
    let snapshot = sample_dpos_snapshot_with_undelegations();
    let address = *snapshot.total_stakes.keys().next().unwrap();
    let count = checked_dpos_undelegations_count_for_validator(&snapshot, address).unwrap();
    let golden = encode_dpos_snapshot_rlp(&snapshot).unwrap();
    let extension = |rows: Vec<([u8; 20], u64)>| {
        let original = Rlp::new(&golden);
        let mut out = RlpStream::new_list(25);
        for index in 0..24 {
            out.append_raw(original.at(index).unwrap().as_raw(), 1);
        }
        out.begin_list(rows.len());
        for (address, value) in rows {
            out.begin_list(2).append(&address.as_slice()).append(&value);
        }
        out.out().to_vec()
    };
    for rows in [
        vec![],
        vec![(address, 65536)],
        vec![(address, u64::from(count))],
        vec![(address, 1), (address, 2)],
        vec![([0xff; 20], 1)],
        vec![([0xff; 20], 1), (address, 2)],
    ] {
        assert!(decode_dpos_snapshot_rlp(&extension(rows)).is_err());
    }
    let mut valid = snapshot.clone();
    set_persisted_undelegations_count(&mut valid, address, count.wrapping_add(1)).unwrap();
    let bytes = encode_dpos_snapshot_rlp(&valid).unwrap();
    assert_eq!(Rlp::new(&bytes).item_count().unwrap(), 25);
    assert_eq!(decode_dpos_snapshot_rlp(&bytes).unwrap(), valid);
    let mut trailing = bytes;
    trailing.push(0);
    assert!(decode_dpos_snapshot_rlp(&trailing).is_err());
}

#[test]
fn actual_uint16_wrap_keeps_zero_counter_with_65536_queue_entries() {
    let mut snapshot = sample_dpos_snapshot_with_undelegations();
    let validator = *snapshot.total_stakes.keys().next().unwrap();
    snapshot.undelegations.clear();
    snapshot.undelegations_v2.clear();
    snapshot.undelegation_v2_last_ids.clear();
    snapshot.undelegations_v2.insert(
        [0x77; 20],
        vec![DposValidatorUndelegationsV2 {
            validator,
            entries: (1..=65535)
                .map(|id| DposUndelegationV2Entry {
                    id,
                    amount: stored_amount(U256::zero()),
                    block: 100,
                })
                .collect(),
        }],
    );
    snapshot.undelegation_v2_last_ids.insert([0x77; 20], 65535);
    assert_eq!(
        checked_dpos_undelegations_count_for_validator(&snapshot, validator).unwrap(),
        65535
    );
    let id = create_undelegation_v2(
        &mut snapshot,
        [0x77; 20],
        validator,
        stored_amount(U256::zero()),
        100,
    )
    .unwrap();
    assert_eq!(id, 65536);
    assert_eq!(queue_undelegations_count(&snapshot, validator), 65536);
    assert_eq!(
        checked_dpos_undelegations_count_for_validator(&snapshot, validator).unwrap(),
        0
    );
    let bytes = encode_dpos_snapshot_rlp(&snapshot).unwrap();
    snapshot = decode_dpos_snapshot_rlp(&bytes).unwrap();
    assert_eq!(
        dpos_undelegations_count_for_validator(&snapshot, validator),
        0
    );
    // Cancellation, like confirmation, decrements only when positive.
    assert!(remove_undelegation_v2(
        &mut snapshot,
        [0x77; 20],
        validator,
        id
    ));
    assert_eq!(
        dpos_undelegations_count_for_validator(&snapshot, validator),
        0
    );
    assert_eq!(queue_undelegations_count(&snapshot, validator), 65535);
    let bytes = encode_dpos_snapshot_rlp(&snapshot).unwrap();
    assert_eq!(decode_dpos_snapshot_rlp(&bytes).unwrap(), snapshot);
}

#[test]
fn retained_counter_cf1_bytes_survive_closed_storage_handle_reopen() {
    let path = temp_db_path("retained-counter-cf1-reopen");
    let mut snapshot = sample_dpos_snapshot_with_undelegations();
    let validator = *snapshot.total_stakes.keys().next().unwrap();
    let count = checked_dpos_undelegations_count_for_validator(&snapshot, validator).unwrap();
    set_persisted_undelegations_count(&mut snapshot, validator, count.wrapping_add(1)).unwrap();
    let raw = encode_dpos_snapshot_rlp(&snapshot).unwrap();
    {
        let storage = Storage::new(Config::new(path.clone())).unwrap();
        // Repository codec fixture only: this test does not adopt a node,
        // authenticate a concrete root or claim execution acceptance.
        storage
            .final_chain()
            .write_block_header_with_snapshots(1, H256::zero(), &[0xc0], &[0xc0], Some(&raw), None)
            .unwrap();
    }
    {
        let storage = Storage::new(Config::new(path.clone())).unwrap();
        let stored = storage.final_chain().dpos_snapshot_raw(1).unwrap().unwrap();
        assert_eq!(stored, raw);
        assert_eq!(decode_dpos_snapshot_rlp(&stored).unwrap(), snapshot);
    }
    let _ = std::fs::remove_dir_all(path);
}
