use super::*;

#[test]
fn undelegation_pages_preserve_order_dynamic_gas_wrapping_and_corruption_rules() {
    let path = temp_db_path("undelegation-page-semantics");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let registered_validator = [1; 20];
    let delegator = [0xa1; 20];
    let final_chain = new_final_chain_with_dpos(
        storage.clone(),
        vec![genesis_validator(
            registered_validator,
            U256::from(10_000u64),
        )],
        U256::from(1_000u64),
        U256::from(1_000u64),
        U256::from(30_000u64),
    );
    let mut snapshot = final_chain.dpos_snapshot(0.into()).unwrap();
    snapshot.undelegations.insert(
        delegator,
        (1u8..=22)
            .map(|index| DposUndelegation {
                validator: [index; 20],
                amount: stored_amount(U256::from(u64::from(index) * 100)),
                block: u64::from(index) + 100,
            })
            .collect(),
    );

    let first_v1 = final_chain
        .encode_dpos_undelegations_from_snapshot(&snapshot, delegator, 0)
        .unwrap();
    assert_eq!(static_dpos_page_header(&first_v1), (20, false));
    assert_eq!(
        static_dpos_page_address(&first_v1, 0, 4),
        registered_validator
    );
    assert_eq!(static_dpos_page_address(&first_v1, 19, 4), [20; 20]);
    assert_eq!(
        u256_from_big_endian(&first_v1[192..224]),
        U256::one(),
        "the current registered-validator flag must be true"
    );
    assert_eq!(
        u256_from_big_endian(&first_v1[192 + 4 * 32..224 + 4 * 32]),
        U256::zero(),
        "a cleanly deleted or never-registered validator must report false"
    );
    assert_eq!(
        dpos_undelegations_storage_read_count(&snapshot, delegator, 0).unwrap(),
        20
    );
    let second_v1 = final_chain
        .encode_dpos_undelegations_from_snapshot(&snapshot, delegator, 1)
        .unwrap();
    assert_eq!(static_dpos_page_header(&second_v1), (2, true));
    assert_eq!(static_dpos_page_address(&second_v1, 0, 4), [21; 20]);
    assert_eq!(
        dpos_undelegations_storage_read_count(&snapshot, delegator, 2).unwrap(),
        1,
        "V1 empty and out-of-range pages retain the one-read minimum"
    );

    let overflow_batch = 0xcccc_cccdu32;
    let overflow_v1 = final_chain
        .encode_dpos_undelegations_from_snapshot(&snapshot, delegator, overflow_batch)
        .unwrap();
    assert_eq!(static_dpos_page_header(&overflow_v1), (18, true));
    assert_eq!(static_dpos_page_address(&overflow_v1, 0, 4), [5; 20]);
    assert_eq!(
        dpos_undelegations_storage_read_count(&snapshot, delegator, overflow_batch).unwrap(),
        1,
        "gas widens the batch while execution wraps uint32 batch * 20"
    );

    snapshot.undelegations_v2.insert(
        delegator,
        vec![
            DposValidatorUndelegationsV2 {
                validator: registered_validator,
                entries: (1u64..=2)
                    .map(|id| DposUndelegationV2Entry {
                        id,
                        amount: stored_amount(U256::from(id * 100)),
                        block: 200 + id,
                    })
                    .collect(),
            },
            DposValidatorUndelegationsV2 {
                validator: [9; 20],
                entries: (3u64..=21)
                    .map(|id| DposUndelegationV2Entry {
                        id,
                        amount: stored_amount(U256::from(id * 100)),
                        block: 200 + id,
                    })
                    .collect(),
            },
        ],
    );
    let first_v2 = final_chain
        .encode_dpos_undelegations_v2_from_snapshot(&snapshot, delegator, 0)
        .unwrap();
    assert_eq!(static_dpos_page_header(&first_v2), (20, false));
    assert_eq!(static_dpos_page_address(&first_v2, 0, 5), [1; 20]);
    assert_eq!(static_dpos_page_address(&first_v2, 2, 5), [9; 20]);
    assert_eq!(
        u256_from_big_endian(&first_v2[96 + 19 * 5 * 32 + 4 * 32..96 + 20 * 5 * 32]),
        U256::from(20u64)
    );
    assert_eq!(
        dpos_undelegations_v2_storage_read_count(&snapshot, delegator, 0).unwrap(),
        44,
        "two group reads plus two reads per returned ID/object"
    );
    let second_v2 = final_chain
        .encode_dpos_undelegations_v2_from_snapshot(&snapshot, delegator, 1)
        .unwrap();
    assert_eq!(static_dpos_page_header(&second_v2), (1, true));
    assert_eq!(
        u256_from_big_endian(&second_v2[96 + 4 * 32..96 + 5 * 32]),
        U256::from(21u64)
    );
    assert_eq!(
        dpos_undelegations_v2_storage_read_count(&snapshot, delegator, 1).unwrap(),
        6
    );
    assert_eq!(
        dpos_undelegations_v2_storage_read_count(&snapshot, delegator, 2).unwrap(),
        4,
        "an out-of-range V2 page still reads each validator and ID count"
    );
    let overflow_v2 = final_chain
        .encode_dpos_undelegations_v2_from_snapshot(&snapshot, delegator, overflow_batch)
        .unwrap();
    assert_eq!(static_dpos_page_header(&overflow_v2), (17, true));
    assert_eq!(
        u256_from_big_endian(&overflow_v2[96 + 4 * 32..96 + 5 * 32]),
        U256::from(5u64)
    );
    assert_eq!(
        dpos_undelegations_v2_storage_read_count(&snapshot, delegator, overflow_batch).unwrap(),
        4
    );
    assert_eq!(
        dpos_undelegations_v2_storage_read_count(&snapshot, [0xff; 20], 0).unwrap(),
        0
    );

    let restarted =
        decode_dpos_snapshot_rlp(&encode_dpos_snapshot_rlp(&snapshot).unwrap()).unwrap();
    assert_eq!(
        final_chain
            .encode_dpos_undelegations_from_snapshot(&restarted, delegator, 0)
            .unwrap(),
        first_v1
    );
    assert_eq!(
        final_chain
            .encode_dpos_undelegations_v2_from_snapshot(&restarted, delegator, 0)
            .unwrap(),
        first_v2
    );

    let mut duplicate_v1 = snapshot.clone();
    duplicate_v1
        .undelegations
        .get_mut(&delegator)
        .unwrap()
        .push(DposUndelegation {
            validator: registered_validator,
            amount: stored_amount_bytes(&[1]),
            block: 1,
        });
    assert!(
        final_chain
            .encode_dpos_undelegations_from_snapshot(&duplicate_v1, delegator, 0)
            .unwrap_err()
            .to_string()
            .contains("duplicate validator")
    );
    let mut empty_v2_group = snapshot.clone();
    empty_v2_group.undelegations_v2.get_mut(&delegator).unwrap()[0]
        .entries
        .clear();
    assert!(
        dpos_undelegations_v2_storage_read_count(&empty_v2_group, delegator, 0)
            .unwrap_err()
            .to_string()
            .contains("empty validator group")
    );
    let mut orphaned_validator = snapshot;
    orphaned_validator
        .validator_metadata
        .insert([9; 20], DposValidatorMetadata::default());
    assert!(
        final_chain
            .encode_dpos_undelegations_v2_from_snapshot(&orphaned_validator, delegator, 0,)
            .unwrap_err()
            .to_string()
            .contains("partially deleted")
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}
