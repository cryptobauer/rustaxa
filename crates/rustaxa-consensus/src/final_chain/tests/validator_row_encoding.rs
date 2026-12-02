use super::*;

#[test]
fn migrated_zero_schema26_roundtrip_is_explicit_and_preserves_native_empty_zero() {
    let mut snapshot = shape_fixture(ValidatorRowShape::Extended);
    snapshot.aspen_supply_state = AspenSupplyState::Migrated {
        total_supply: StoredDposTokenAmount::canonical_u256_after_mutation(U256::zero()),
        current_yield: AspenYield::default(),
    };
    let encoded = encode_dpos_snapshot_rlp(&snapshot).unwrap();
    assert_eq!(Rlp::new(&encoded).item_count().unwrap(), 26);
    assert_eq!(
        Rlp::new(&encoded).at(9).unwrap().data().unwrap(),
        [0_u8; 32]
    );
    assert_eq!(decode_dpos_snapshot_rlp(&encoded).unwrap(), snapshot);
    let native = canonical_concrete_precompile_storage(&snapshot, true).unwrap();
    assert!(native[&(DPOS_CONTRACT_ADDRESS, concrete_storage_key(&[&[7]]))].contains(&Vec::new()));
    let ambiguous =
        replace_migrated_zero_snapshot_field(&encoded, 9, &rlp::encode(&Vec::<u8>::new()));
    assert!(matches!(
        decode_dpos_snapshot_rlp(&ambiguous)
            .unwrap()
            .aspen_supply_state,
        AspenSupplyState::Unmigrated { .. }
    ));
    let mut nonzero = snapshot.clone();
    nonzero.aspen_supply_state = AspenSupplyState::Migrated {
        total_supply: StoredDposTokenAmount::canonical_u256_after_mutation(U256::one()),
        current_yield: AspenYield(7),
    };
    let raw = encode_dpos_snapshot_rlp(&nonzero).unwrap();
    assert_eq!(Rlp::new(&raw).at(9).unwrap().data().unwrap(), [1]);
    assert_eq!(decode_dpos_snapshot_rlp(&raw).unwrap(), nonzero);
    let mut compatibility = snapshot.clone();
    compatibility.validator_row_authority = ValidatorRowAuthority::CompatibilityOnly;
    assert!(
        encode_dpos_snapshot_rlp(&compatibility)
            .unwrap_err()
            .to_string()
            .contains("ZERO_SUPPLY_PERSISTENCE_AUTHORITY")
    );
    compatibility.aspen_supply_state = AspenSupplyState::Unmigrated {
        minted_tokens: StoredDposTokenAmount::default(),
    };
    assert_eq!(
        encode_dpos_snapshot_rlp(&compatibility).unwrap(),
        encode_pre_counter_schema24_golden(&compatibility).unwrap()
    );
    let mut foreign = snapshot.clone();
    foreign.aspen_supply_state = AspenSupplyState::Migrated {
        total_supply: StoredDposTokenAmount::from_snapshot_bytes(&[0; 32], "foreign-zero").unwrap(),
        current_yield: AspenYield::default(),
    };
    assert!(
        encode_dpos_snapshot_rlp(&foreign)
            .unwrap_err()
            .to_string()
            .contains("ZERO_SUPPLY_PERSISTENCE_AUTHORITY")
    );
}

#[test]
fn migrated_zero_schema26_rejects_conflicts_foreign_widths_and_legacy_markers() {
    let mut snapshot = shape_fixture(ValidatorRowShape::Extended);
    snapshot.aspen_supply_state = AspenSupplyState::Migrated {
        total_supply: StoredDposTokenAmount::canonical_u256_after_mutation(U256::zero()),
        current_yield: AspenYield::default(),
    };
    let encoded = encode_dpos_snapshot_rlp(&snapshot).unwrap();
    for width in (1..=33).filter(|n| *n != 32) {
        assert!(
            decode_dpos_snapshot_rlp(&replace_migrated_zero_snapshot_field(
                &encoded,
                9,
                &rlp::encode(&vec![0_u8; width])
            ))
            .is_err(),
            "zero width {width}"
        );
    }
    for minted in [vec![1_u8], vec![0_u8; 32]] {
        assert!(
            decode_dpos_snapshot_rlp(&replace_migrated_zero_snapshot_field(
                &encoded,
                8,
                &rlp::encode(&minted)
            ))
            .unwrap_err()
            .to_string()
            .contains("ZERO_SUPPLY_MARKER_CONFLICT")
        );
    }
    assert!(
        decode_dpos_snapshot_rlp(&replace_migrated_zero_snapshot_field(
            &encoded,
            10,
            &rlp::encode(&1_u64)
        ))
        .unwrap_err()
        .to_string()
        .contains("ZERO_SUPPLY_MARKER_CONFLICT")
    );
    let mut bad_shape = RlpStream::new_list(3);
    bad_shape.append(&1_u8).append(&false).begin_list(0);
    assert!(
        decode_dpos_snapshot_rlp(&replace_migrated_zero_snapshot_field(
            &encoded,
            25,
            &bad_shape.out()
        ))
        .is_err()
    );
    let mut trailing = encoded.clone();
    trailing.push(0);
    assert!(decode_dpos_snapshot_rlp(&trailing).is_err());
    let mut noncanonical = vec![0xb8, 0x20];
    noncanonical.extend_from_slice(&[0_u8; 32]);
    assert!(
        decode_dpos_snapshot_rlp(&replace_migrated_zero_snapshot_field(
            &encoded,
            9,
            &noncanonical
        ))
        .is_err()
    );
    for fields in [24, 25] {
        let parsed = Rlp::new(&encoded);
        let mut legacy = RlpStream::new_list(fields);
        for i in 0..fields {
            legacy.append_raw(parsed.at(i).unwrap().as_raw(), 1);
        }
        assert!(
            decode_dpos_snapshot_rlp(&legacy.out())
                .unwrap_err()
                .to_string()
                .contains("ZERO_TOTAL_SUPPLY")
        );
    }
}

#[test]
fn validator_row_shape_codec_preserves_old25_and_distinguishes_zero_queue_shapes() {
    let mut compatibility = sample_dpos_snapshot_with_undelegations();
    let validator = *compatibility.total_stakes.keys().next().unwrap();
    let count = checked_dpos_undelegations_count_for_validator(&compatibility, validator)
        .unwrap()
        .wrapping_add(7);
    let old24 = encode_pre_counter_schema24_golden(&compatibility).unwrap();
    set_persisted_undelegations_count(&mut compatibility, validator, count).unwrap();
    let mut old25 = RlpStream::new_list(25);
    let body = Rlp::new(&old24);
    for i in 0..24 {
        old25.append_raw(body.at(i).unwrap().as_raw(), 1);
    }
    old25
        .begin_list(1)
        .begin_list(2)
        .append(&validator.as_slice())
        .append(&count);
    let old25 = old25.out().to_vec();
    assert_eq!(encode_dpos_snapshot_rlp(&compatibility).unwrap(), old25);
    assert_eq!(
        decode_dpos_snapshot_rlp(&old25)
            .unwrap()
            .validator_row_authority,
        ValidatorRowAuthority::CompatibilityOnly
    );
    let mut legacy = shape_fixture(ValidatorRowShape::LegacyV1);
    legacy.undelegations.clear();
    legacy.undelegations_v2.clear();
    let raw = encode_dpos_snapshot_rlp(&legacy).unwrap();
    assert_eq!(Rlp::new(&raw).item_count().unwrap(), 26);
    assert_eq!(Rlp::new(&raw).at(24).unwrap().item_count().unwrap(), 0);
    assert_eq!(decode_dpos_snapshot_rlp(&raw).unwrap(), legacy);
    assert_eq!(
        Rlp::new(&encode_persisted_validator_row(&legacy, validator, true).unwrap())
            .item_count()
            .unwrap(),
        4
    );
    let mut extended = legacy.clone();
    record_validator_metadata_write(&mut extended, validator, true, 0).unwrap();
    assert_ne!(encode_dpos_snapshot_rlp(&extended).unwrap(), raw);
    assert_eq!(
        Rlp::new(&encode_persisted_validator_row(&extended, validator, false).unwrap())
            .item_count()
            .unwrap(),
        2
    );
    assert_eq!(
        decode_dpos_snapshot_rlp(&encode_dpos_snapshot_rlp(&extended).unwrap()).unwrap(),
        extended
    );
}

#[test]
fn validator_row_shape_codec_rejects_noncanonical_conflicting_and_incomplete_authority() {
    let legacy = shape_fixture(ValidatorRowShape::LegacyV1);
    let validator = *legacy.total_stakes.keys().next().unwrap();
    let raw = encode_dpos_snapshot_rlp(&legacy).unwrap();
    let replace = |version: u8, complete: bool, rows: Vec<([u8; 20], u8)>, counter: Option<u16>| {
        let old = Rlp::new(&raw);
        let mut out = RlpStream::new_list(26);
        for i in 0..24 {
            out.append_raw(old.at(i).unwrap().as_raw(), 1);
        }
        out.begin_list(usize::from(counter.is_some()));
        if let Some(count) = counter {
            out.begin_list(2)
                .append(&validator.as_slice())
                .append(&count);
        }
        out.begin_list(3)
            .append(&version)
            .append(&complete)
            .begin_list(rows.len());
        for (address, tag) in rows {
            out.begin_list(2).append(&address.as_slice()).append(&tag);
        }
        out.out().to_vec()
    };
    for (version, complete, rows, counter) in [
        (2, true, vec![(validator, 0)], None),
        (1, false, vec![(validator, 0)], None),
        (1, true, vec![], None),
        (1, true, vec![(validator, 2)], None),
        (1, true, vec![(validator, 0), (validator, 0)], None),
        (1, true, vec![([0xff; 20], 0), (validator, 0)], None),
        (1, true, vec![([0xff; 20], 0)], None),
        (1, true, vec![(validator, 0)], Some(0)),
        (1, true, vec![(validator, 0)], Some(1)),
    ] {
        assert!(decode_dpos_snapshot_rlp(&replace(version, complete, rows, counter)).is_err());
    }
    let mut trailing = raw.clone();
    trailing.push(0);
    assert!(decode_dpos_snapshot_rlp(&trailing).is_err());
    let mut empty = legacy.clone();
    empty
        .total_stakes
        .insert(validator, StoredDposTokenAmount::default());
    empty
        .commission_rewards
        .insert(validator, StoredDposTokenAmount::default());
    empty
        .reward_reference_graph
        .delete_cursor(&validator, &[0x11; 20])
        .unwrap();
    empty.delegations.clear();
    empty.delegation_reward_cursors.clear();
    empty.delegator_validators.clear();
    remove_dpos_validator(&mut empty, validator, true).unwrap();
    assert!(empty.total_stakes.is_empty() && empty.has_complete_validator_shapes());
    assert_eq!(
        decode_dpos_snapshot_rlp(&encode_dpos_snapshot_rlp(&empty).unwrap()).unwrap(),
        empty
    );
    let mut contradictory = legacy;
    contradictory
        .retained_undelegation_counts
        .insert(validator, StoredUndelegationCounter(0));
    assert!(encode_dpos_snapshot_rlp(&contradictory).is_err());
}

#[test]
fn validator_row_shape_mixed_catalog_binds_each_shape_without_period_inference() {
    let mut mixed = shape_fixture(ValidatorRowShape::LegacyV1);
    let source = [0x22; 20];
    let other = [0x44; 20];
    mixed
        .total_stakes
        .insert(other, StoredDposTokenAmount::default());
    mixed
        .validator_metadata
        .insert(other, mixed.validator_metadata[&source].clone());
    mixed.vrf_keys.insert(other, mixed.vrf_keys[&source]);
    mixed.vote_counts.insert(other, 0);
    mixed.validator_order.push(other);
    mixed
        .reward_reference_graph
        .bootstrap_node(
            NodeKey {
                validator: other,
                block: 1,
            },
            Node {
                reward_per_stake: DposRewardIndex::zero(),
                count: 1,
            },
            true,
            &[],
        )
        .unwrap();
    if let ValidatorRowAuthority::Complete(rows) = &mut mixed.validator_row_authority {
        rows.insert(other, ValidatorRowShape::Extended);
    }
    let raw = shape_catalog(&mixed);
    let mut scaffold = mixed.clone();
    scaffold.validator_row_authority = ValidatorRowAuthority::CompatibilityOnly;
    let bound = stage_validator_rows_from_authenticated_catalog(&scaffold, &raw, false).unwrap();
    assert_eq!(bound, mixed);
    assert_eq!(
        checked_validator_row_shape(&bound, source).unwrap(),
        Some(ValidatorRowShape::LegacyV1)
    );
    assert_eq!(
        checked_validator_row_shape(&bound, other).unwrap(),
        Some(ValidatorRowShape::Extended)
    );
    assert_eq!(
        decode_dpos_snapshot_rlp(&encode_dpos_snapshot_rlp(&bound).unwrap()).unwrap(),
        bound
    );
}

#[test]
fn validator_row_shape_catalog_binding_is_staged_complete_and_conflict_rejecting() {
    // Constructed pure staging inputs, not a proof of a concrete root. The
    // production ingress alone obtains this map from root-bound readers.
    let legacy = shape_fixture(ValidatorRowShape::LegacyV1);
    let validator = *legacy.total_stakes.keys().next().unwrap();
    assert!(queue_undelegations_count(&legacy, validator) > 0);
    let raw = shape_catalog(&legacy);
    let mut scaffold = legacy.clone();
    scaffold.validator_row_authority = ValidatorRowAuthority::CompatibilityOnly;
    let bound = stage_validator_rows_from_authenticated_catalog(&scaffold, &raw, true).unwrap();
    assert_eq!(bound, legacy);
    assert_eq!(
        checked_dpos_undelegations_count_for_validator(&bound, validator).unwrap(),
        0
    );
    let mut ext = legacy.clone();
    record_validator_metadata_write(&mut ext, validator, true, 9).unwrap();
    let ext_raw = shape_catalog(&ext);
    let promoted =
        stage_validator_rows_from_authenticated_catalog(&scaffold, &ext_raw, true).unwrap();
    assert_eq!(promoted, ext);
    assert!(stage_validator_rows_from_authenticated_catalog(&legacy, &ext_raw, true).is_err());
    let mut established = scaffold.clone();
    set_persisted_undelegations_count(&mut established, validator, 8).unwrap();
    assert!(stage_validator_rows_from_authenticated_catalog(&established, &ext_raw, true).is_err());
    assert!(stage_validator_rows_from_authenticated_catalog(&established, &raw, true).is_err());
    for key in [
        (
            DPOS_CONTRACT_ADDRESS,
            concrete_storage_key(&[&[0, 0], &validator]),
        ),
        (
            DPOS_CONTRACT_ADDRESS,
            concrete_storage_key(&[&[0, 2], &validator]),
        ),
        (
            DPOS_CONTRACT_ADDRESS,
            concrete_storage_key(&[&[0, 1], &validator]),
        ),
    ] {
        let mut partial = raw.clone();
        partial.remove(&key);
        assert!(
            stage_validator_rows_from_authenticated_catalog(&scaffold, &partial, true).is_err()
        );
        let mut malformed = raw.clone();
        malformed.insert(key, Some(vec![0xff]));
        assert!(
            stage_validator_rows_from_authenticated_catalog(&scaffold, &malformed, true).is_err()
        );
    }
    assert_eq!(
        scaffold.validator_row_authority,
        ValidatorRowAuthority::CompatibilityOnly
    );
    assert_eq!(shape_catalog(&legacy), raw);
}

#[test]
fn validator_row_shape_binding_rejects_malformed_incoming_authority_without_repair() {
    let mut extended = shape_fixture(ValidatorRowShape::Extended);
    let validator = *extended.total_stakes.keys().next().unwrap();
    let count = u16::try_from(queue_undelegations_count(&extended, validator)).unwrap();
    record_validator_metadata_write(&mut extended, validator, true, count).unwrap();
    let raw = shape_catalog(&extended);
    let mut compatibility = extended.clone();
    compatibility.validator_row_authority = ValidatorRowAuthority::CompatibilityOnly;
    for orphan in [false, true] {
        let mut malformed = compatibility.clone();
        malformed.retained_undelegation_counts.insert(
            if orphan { [0xff; 20] } else { validator },
            StoredUndelegationCounter(if orphan { 1 } else { count }),
        );
        let before = malformed.clone();
        // A redundant incoming count could otherwise match the raw row
        // and disappear during normalization, falsely repairing authority.
        assert!(stage_validator_rows_from_authenticated_catalog(&malformed, &raw, true).is_err());
        assert_eq!(malformed, before);
    }
    let mut malformed = compatibility.clone();
    malformed.total_stakes.insert(
        validator,
        stored_amount(compatibility.total_stakes[&validator].as_u256() + U256::from(1)),
    );
    let before = malformed.clone();
    assert!(stage_validator_rows_from_authenticated_catalog(&malformed, &raw, true).is_err());
    assert_eq!(malformed, before);
    assert_eq!(shape_catalog(&extended), raw);
}

#[test]
fn validator_row_shape_cf1_closed_handle_reopen_preserves_legacy_zero_without_queue() {
    let path = temp_db_path("validator-row-shape-reopen");
    let mut snapshot = shape_fixture(ValidatorRowShape::LegacyV1);
    snapshot.undelegations.clear();
    snapshot.undelegations_v2.clear();
    let raw = encode_dpos_snapshot_rlp(&snapshot).unwrap();
    {
        let storage = Storage::new(Config::new(path.clone())).unwrap();
        storage
            .final_chain()
            .write_block_header_with_snapshots(1, H256::zero(), &[0xc0], &[0xc0], Some(&raw), None)
            .unwrap();
    }
    {
        let storage = Storage::new(Config::new(path.clone())).unwrap();
        let bytes = storage.final_chain().dpos_snapshot_raw(1).unwrap().unwrap();
        assert_eq!(bytes, raw);
        assert_eq!(decode_dpos_snapshot_rlp(&bytes).unwrap(), snapshot);
    }
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn validator_row_shape_genesis_freshness_and_orphan_admission_are_exact() {
    for header in [false, true] {
        for head in [false, true] {
            for snapshot in [false, true] {
                let result = owned_genesis_initialization(header, head, snapshot);
                if !header && snapshot {
                    assert!(result.is_err());
                } else {
                    assert_eq!(result.unwrap(), !header && !head && !snapshot);
                }
            }
        }
    }
}
