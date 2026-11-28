use super::*;

#[test]
fn dpos_delegate_reports_maximum_before_minimum_when_both_fail() {
    let path = temp_db_path("dpos-typed-delegate-error-order");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let validator = [0x41; 20];
    let delegator = [0x42; 20];
    let mut final_chain = new_final_chain_with_dpos(
        storage.clone(),
        vec![genesis_validator(validator, U256::from(10u64))],
        U256::one(),
        U256::one(),
        U256::from(10u64),
    );
    final_chain.dpos_minimum_deposit = DposTokenAmount::from(U256::from(5u64));
    let mut snapshot = final_chain.dpos_snapshot(0.into()).unwrap();
    let snapshot_before = snapshot.clone();
    let mut accounts = HashMap::new();

    let outcome = final_chain
        .apply_dpos_delegate(
            &mut snapshot,
            &mut accounts,
            delegator,
            validator,
            u256_to_big_endian(U256::one()),
        )
        .unwrap();

    assert_eq!(
        outcome.contract_error,
        Some(DposContractError::ValidatorsMaxStakeExceeded)
    );
    assert_eq!(snapshot, snapshot_before);
    assert!(accounts.is_empty());

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn legacy_dpos_snapshot_self_delegation_synthesis_preserves_total_stake_bytes() {
    let validator = [0x22; 20];
    let cases = [
        (
            "schema-5-fixed32",
            false,
            [vec![0; 30], vec![1, 2]].concat(),
        ),
        ("schema-5-minimal", false, vec![1, 2]),
        ("schema-6-fixed32", true, [vec![0; 30], vec![1, 2]].concat()),
        ("schema-6-minimal", true, vec![1, 2]),
    ];
    for (name, include_vrf_keys, total_stake) in cases {
        let mut snapshot = sample_dpos_snapshot_with_undelegations();
        snapshot
            .total_stakes
            .insert(validator, stored_amount_bytes(&total_stake));
        let legacy =
            encode_legacy_dpos_snapshot_before_delegation_ledger(&snapshot, include_vrf_keys);
        let decoded = decode_dpos_snapshot_rlp(&legacy).unwrap();
        assert_eq!(
            decoded.delegations[&validator][&validator].to_snapshot_bytes(),
            total_stake,
            "{name}"
        );

        let upgraded =
            decode_dpos_snapshot_rlp(&encode_dpos_snapshot_rlp(&decoded).unwrap()).unwrap();
        assert_eq!(
            upgraded.delegations[&validator][&validator], decoded.total_stakes[&validator],
            "{name} upgraded current representation"
        );
    }
}

#[test]
fn dpos_principal_ledger_validation_rejects_corruption_and_preserves_legacy_exceptions() {
    let validator = [0x22; 20];
    let delegator = [0x11; 20];

    let mut mismatch = sample_dpos_snapshot_with_undelegations();
    mismatch
        .total_stakes
        .insert(validator, stored_amount(U256::from(10_001u64)));
    assert!(
        encode_dpos_snapshot_rlp(&mismatch)
            .unwrap_err()
            .to_string()
            .contains("FINAL_CHAIN_DPOS_PRINCIPAL_AGGREGATE_MISMATCH")
    );

    let mut orphan = sample_dpos_snapshot_with_undelegations();
    orphan.total_stakes.remove(&validator);
    assert!(
        encode_dpos_snapshot_rlp(&orphan)
            .unwrap_err()
            .to_string()
            .contains("FINAL_CHAIN_DPOS_PRINCIPAL_ORPHAN_VALIDATOR")
    );

    let mut overflow = sample_dpos_snapshot_with_undelegations();
    overflow
        .delegations
        .get_mut(&validator)
        .unwrap()
        .insert(delegator, stored_amount(U256::MAX));
    overflow
        .delegations
        .get_mut(&validator)
        .unwrap()
        .insert([0x44; 20], stored_amount(U256::one()));
    assert!(
        encode_dpos_snapshot_rlp(&overflow)
            .unwrap_err()
            .to_string()
            .contains("FINAL_CHAIN_DPOS_PRINCIPAL_SUM_OVERFLOW")
    );

    mismatch
        .redelegate_same_validator_corruption
        .insert(validator);
    assert!(encode_dpos_snapshot_rlp(&mismatch).is_ok());

    let mut incomplete = sample_dpos_snapshot_with_undelegations();
    incomplete
        .total_stakes
        .insert(validator, stored_amount(U256::from(10_001u64)));
    incomplete.delegation_ledger_history_complete = false;
    assert!(encode_dpos_snapshot_rlp(&incomplete).is_ok());
}

#[test]
fn total_delegation_restart_guard_distinguishes_principal_ledger_schemas() {
    let snapshot = sample_dpos_snapshot_with_undelegations();
    let delegator = [0x11; 20];

    for include_vrf_keys in [false, true] {
        let legacy =
            encode_legacy_dpos_snapshot_before_delegation_ledger(&snapshot, include_vrf_keys);
        let decoded = decode_dpos_snapshot_rlp(&legacy).unwrap();
        assert!(!decoded.delegation_ledger_history_complete);
        assert!(
            FinalChain::encode_dpos_total_delegation_from_snapshot(&decoded, delegator)
                .unwrap_err()
                .to_string()
                .contains("delegation ledger is incomplete")
        );
        let restarted =
            decode_dpos_snapshot_rlp(&encode_dpos_snapshot_rlp(&decoded).unwrap()).unwrap();
        assert!(
            !restarted.delegation_ledger_history_complete,
            "the schema-five/six rebuild requirement must survive re-encoding"
        );
    }

    let schema_seven = decode_dpos_snapshot_rlp(
        &encode_legacy_dpos_snapshot_with_delegation_ledger(&snapshot),
    )
    .unwrap();
    assert!(schema_seven.delegation_ledger_history_complete);
    assert_eq!(
        u256_from_big_endian(
            &FinalChain::encode_dpos_total_delegation_from_snapshot(&schema_seven, delegator,)
                .unwrap()
        ),
        U256::from(10_000u64)
    );
    let restarted_schema_seven =
        decode_dpos_snapshot_rlp(&encode_dpos_snapshot_rlp(&schema_seven).unwrap()).unwrap();
    assert!(restarted_schema_seven.delegation_ledger_history_complete);

    let current = decode_dpos_snapshot_rlp(&encode_dpos_snapshot_rlp(&snapshot).unwrap()).unwrap();
    assert!(current.delegation_ledger_history_complete);
    assert_eq!(current, snapshot);
}

#[test]
fn total_delegation_uses_authoritative_membership_for_direct_value_gas_and_corruption() {
    let path = temp_db_path("total-delegation-direct-semantics");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let final_chain = new_final_chain_with_dpos(
        storage.clone(),
        vec![],
        U256::zero(),
        U256::from(1_000u64),
        U256::from(30_000u64),
    );
    let delegator = [0x11; 20];
    let first_validator = [0x22; 20];
    let second_validator = [0x44; 20];
    let mut snapshot = sample_dpos_snapshot_with_undelegations();
    snapshot.delegations.insert(
        second_validator,
        BTreeMap::from([(delegator, stored_amount(U256::from(7_000u64)))]),
    );
    snapshot
        .delegator_validators
        .insert(delegator, vec![second_validator, first_validator]);
    final_chain
        .insert_dpos_snapshot(0.into(), snapshot.clone())
        .unwrap();

    let input = get_total_delegation_input(delegator);
    let direct = final_chain
        .call(dpos_call_request(0, input.clone()))
        .unwrap();
    assert_eq!(direct.gas_used.as_u64(), 2 * DPOS_BATCH_GET_REWARDS_GAS);
    assert_eq!(
        u256_from_big_endian(&direct.code_retval),
        U256::from(17_000u64)
    );
    let empty = final_chain
        .call(dpos_call_request(0, get_total_delegation_input([0xff; 20])))
        .unwrap();
    assert_eq!(empty.gas_used.as_u64(), 0);
    assert_eq!(u256_from_big_endian(&empty.code_retval), U256::zero());

    let mut high_address_and_trailing = input;
    high_address_and_trailing[4..16].fill(0xff);
    high_address_and_trailing.extend_from_slice(&[0xaa, 0xbb]);
    let permissive = final_chain
        .call(dpos_call_request(0, high_address_and_trailing))
        .unwrap();
    assert_eq!(permissive.code_retval, direct.code_retval);
    assert_eq!(permissive.gas_used.as_u64(), direct.gas_used.as_u64());

    let malformed = final_chain
        .call(dpos_call_request(
            0,
            DPOS_GET_TOTAL_DELEGATION_SELECTOR.to_vec(),
        ))
        .unwrap();
    assert_eq!(malformed.gas_used.as_u64(), 0);
    assert!(!malformed.code_err.is_empty());

    let mut duplicate = snapshot.clone();
    duplicate
        .delegator_validators
        .get_mut(&delegator)
        .unwrap()
        .push(second_validator);
    assert!(
        FinalChain::encode_dpos_total_delegation_from_snapshot(&duplicate, delegator)
            .unwrap_err()
            .to_string()
            .contains("duplicate validator")
    );
    let mut dangling = snapshot.clone();
    dangling
        .delegations
        .get_mut(&second_validator)
        .unwrap()
        .remove(&delegator);
    assert!(
        dpos_total_delegation_storage_read_count(&dangling, delegator)
            .unwrap_err()
            .to_string()
            .contains("missing principal row")
    );
    let mut overflow = snapshot;
    overflow
        .delegations
        .get_mut(&first_validator)
        .unwrap()
        .insert(delegator, stored_amount(U256::MAX));
    overflow
        .delegations
        .get_mut(&second_validator)
        .unwrap()
        .insert(delegator, stored_amount(U256::one()));
    assert!(
        FinalChain::encode_dpos_total_delegation_from_snapshot(&overflow, delegator)
            .unwrap_err()
            .to_string()
            .contains("total delegation overflow")
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}
