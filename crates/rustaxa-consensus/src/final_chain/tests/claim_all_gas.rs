use super::*;

#[test]
fn dpos_claim_all_contextualizes_missing_delegation_before_mutation() {
    let path = temp_db_path("dpos-typed-claim-all-context");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let delegator = [0x61; 20];
    let validator = [0x62; 20];
    let final_chain = new_final_chain_with_dpos(
        storage.clone(),
        vec![],
        U256::one(),
        U256::one(),
        U256::from(100u64),
    );
    let mut snapshot = final_chain.dpos_snapshot(0.into()).unwrap();
    snapshot
        .delegator_validators
        .insert(delegator, vec![validator]);
    let snapshot_before = snapshot.clone();
    let mut accounts = HashMap::new();

    let outcome = final_chain
        .apply_dpos_claim_all_rewards(&mut snapshot, &mut accounts, delegator, None)
        .unwrap();

    let expected = DposContractError::ClaimAllValidator {
        source: Box::new(DposContractError::NonExistentDelegation),
        validator,
    };
    assert_eq!(outcome.contract_error, Some(expected));
    assert_eq!(snapshot, snapshot_before);
    assert!(accounts.is_empty());

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn dpos_claim_all_preserves_first_hard_error_before_later_business_error() {
    let path = temp_db_path("dpos-typed-claim-all-first-error");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let delegator = [0x11; 20];
    let first_validator = [0x22; 20];
    let missing_validator = [0x63; 20];
    let final_chain = new_final_chain(storage.clone(), 200_000, 0, Vec::new(), Vec::new());
    let mut snapshot = sample_dpos_snapshot_with_undelegations();
    snapshot
        .reward_reference_graph
        .delete_cursor(&first_validator, &delegator)
        .unwrap();
    snapshot
        .delegator_validators
        .get_mut(&delegator)
        .unwrap()
        .push(missing_validator);
    let snapshot_before = snapshot.clone();
    let mut accounts = HashMap::new();

    let error = final_chain
        .apply_dpos_claim_all_rewards(&mut snapshot, &mut accounts, delegator, None)
        .unwrap_err();

    assert!(error.to_string().contains("missing cursor"));
    assert_eq!(snapshot, snapshot_before);
    assert!(accounts.is_empty());

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn decode_dpos_transaction_gates_legacy_claim_all_batch_selector() {
    let owner = [0x44; 20];
    let decoded = decode_dpos_transaction(
        &claim_all_rewards_batch_input(7u32),
        owner,
        9.into(),
        10.into(),
        0.into(),
    )
    .unwrap();
    match decoded {
        DposTransaction::ClaimAllRewards {
            delegator,
            batch: Some(7),
        } => assert_eq!(delegator, owner),
        _ => panic!("expected legacy batched claimAllRewards"),
    }

    let err = match decode_dpos_transaction(
        &claim_all_rewards_batch_input(0u32),
        owner,
        10.into(),
        10.into(),
        0.into(),
    ) {
        Ok(_) => {
            panic!("expected legacy batched claimAllRewards to be rejected at fix boundary")
        }
        Err(err) => err,
    };
    assert!(
        err.to_string()
            .contains("unsupported DPoS selector 0x09b72e00")
    );

    let mut malformed_batch_input = claim_all_rewards_batch_input(1);
    malformed_batch_input.push(0);
    let decoded =
        decode_dpos_transaction(&malformed_batch_input, owner, 9.into(), 10.into(), 0.into())
            .unwrap();
    match decoded {
        DposTransaction::ClaimAllRewards {
            delegator,
            batch: Some(1),
        } => assert_eq!(delegator, owner),
        _ => panic!("expected trailing-byte legacy batched claimAllRewards to be accepted"),
    };

    let decoded = decode_dpos_transaction(
        &claim_all_rewards_input(),
        owner,
        10.into(),
        10.into(),
        0.into(),
    )
    .unwrap();
    match decoded {
        DposTransaction::ClaimAllRewards {
            delegator,
            batch: None,
        } => assert_eq!(delegator, owner),
        _ => panic!("expected current no-arg claimAllRewards"),
    }

    let mut malformed_claim_all_input = claim_all_rewards_input();
    malformed_claim_all_input.push(1);
    let decoded = decode_dpos_transaction(
        &malformed_claim_all_input,
        owner,
        10.into(),
        10.into(),
        0.into(),
    )
    .unwrap();
    match decoded {
        DposTransaction::ClaimAllRewards {
            delegator,
            batch: None,
        } => assert_eq!(delegator, owner),
        _ => panic!("expected trailing-byte no-arg claimAllRewards to be accepted"),
    }

    let validator = [0x45; 20];
    let decoded = decode_dpos_transaction(
        &claim_commission_rewards_input(validator),
        owner,
        10.into(),
        10.into(),
        0.into(),
    )
    .unwrap();
    match decoded {
        DposTransaction::ClaimCommissionRewards {
            owner: decoded_owner,
            validator: decoded_validator,
        } => {
            assert_eq!(decoded_owner, owner);
            assert_eq!(decoded_validator, validator);
        }
        _ => panic!("expected claimCommissionRewards"),
    }

    let decoded = decode_dpos_transaction(
        &set_commission_input(validator, 1250u16),
        owner,
        10.into(),
        10.into(),
        0.into(),
    )
    .unwrap();
    match decoded {
        DposTransaction::SetCommission {
            owner: decoded_owner,
            validator: decoded_validator,
            commission,
        } => {
            assert_eq!(decoded_owner, owner);
            assert_eq!(decoded_validator, validator);
            assert_eq!(commission, 1250);
        }
        _ => panic!("expected setCommission"),
    }

    let decoded = decode_dpos_transaction(
        &set_validator_info_input(validator, "new description", "new endpoint"),
        owner,
        10.into(),
        10u64.into(),
        0u64.into(),
    )
    .unwrap();
    match decoded {
        DposTransaction::SetValidatorInfo {
            owner: decoded_owner,
            validator: decoded_validator,
            description,
            endpoint,
        } => {
            assert_eq!(decoded_owner, owner);
            assert_eq!(decoded_validator, validator);
            assert_eq!(description, b"new description".to_vec());
            assert_eq!(endpoint, b"new endpoint".to_vec());
        }
        _ => panic!("expected setValidatorInfo"),
    }

    let decoded = decode_dpos_transaction(
        &confirm_undelegate_input(validator),
        owner,
        10.into(),
        10.into(),
        0.into(),
    )
    .unwrap();
    match decoded {
        DposTransaction::ConfirmUndelegate {
            delegator,
            validator: decoded_validator,
        } => {
            assert_eq!(delegator, owner);
            assert_eq!(decoded_validator, validator);
        }
        _ => panic!("expected confirmUndelegate"),
    }

    let decoded = decode_dpos_transaction(
        &cancel_undelegate_input(validator),
        owner,
        10.into(),
        10.into(),
        0.into(),
    )
    .unwrap();
    match decoded {
        DposTransaction::CancelUndelegate {
            delegator,
            validator: decoded_validator,
        } => {
            assert_eq!(delegator, owner);
            assert_eq!(decoded_validator, validator);
        }
        _ => panic!("expected cancelUndelegate"),
    }
}

#[test]
fn claim_all_batch_item_count_matches_legacy_page_gas_rules() {
    assert_eq!(dpos_batch_items_count(0, 0, 10).unwrap(), 1);
    assert_eq!(dpos_batch_items_count(12, 0, 10).unwrap(), 10);
    assert_eq!(dpos_batch_items_count(12, 1, 10).unwrap(), 2);
    assert_eq!(dpos_batch_items_count(12, 2, 10).unwrap(), 1);
}

#[test]
fn claim_all_rewards_batch_end_output_matches_legacy_boundaries_without_reselection() {
    let is_end = |count, batch| dpos_claim_all_rewards_batch_is_end(count, batch).unwrap();
    assert!(!is_end(11, 0));
    assert!(is_end(11, 1));
    assert!(is_end(10, 0));
    assert!(is_end(11, 2));
    assert!(is_end(0, 0));
    let wrapping_batch = u32::MAX / DPOS_CLAIM_ALL_REWARDS_MAX_COUNT as u32 + 1;
    assert!(is_end(11, wrapping_batch));

    let path = temp_db_path("claim-all-batch-output-boundaries");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let final_chain = new_final_chain(storage.clone(), 200_000, 0, Vec::new(), Vec::new());
    let mut snapshot = sample_dpos_snapshot_with_undelegations();
    let mut accounts = HashMap::new();
    let delegator = [0x99; 20];
    let output = final_chain
        .apply_dpos_claim_all_rewards(&mut snapshot, &mut accounts, delegator, Some(0))
        .unwrap();
    assert_eq!(output.status_code, 1);
    assert_eq!(output.code_retval, abi_word_from_bool(true).to_vec());

    let output = final_chain
        .apply_dpos_claim_all_rewards(&mut snapshot, &mut accounts, delegator, None)
        .unwrap();
    assert_eq!(output.status_code, 1);
    assert!(output.code_retval.is_empty());

    let before_wrapping_call = snapshot.clone();
    let output = final_chain
        .apply_dpos_claim_all_rewards(
            &mut snapshot,
            &mut accounts,
            [0x11; 20],
            Some(wrapping_batch),
        )
        .unwrap();
    assert_eq!(output.status_code, 1);
    assert_eq!(output.code_retval, abi_word_from_bool(true).to_vec());
    assert_eq!(snapshot, before_wrapping_call);

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn update_dpos_claim_gas_snapshot_handles_v2_confirm_and_cancel_restore() {
    let path = temp_db_path("dpos-claim-gas-snapshot-v2-cancel-restore");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let final_chain = new_final_chain(storage.clone(), 200_000, 0, vec![], vec![]);
    let mut snapshot = sample_dpos_snapshot_with_undelegations();
    let delegator = [0x11u8; 20];
    let validator = [0x22u8; 20];

    update_dpos_claim_gas_snapshot(
        &mut snapshot,
        &DposTransaction::ConfirmUndelegateV2 {
            delegator,
            validator,
            id: 1,
        },
    )
    .unwrap();
    assert!(
        !snapshot
            .undelegations_v2
            .get(&delegator)
            .is_some_and(|groups| {
                groups.iter().any(|group| {
                    group.validator == validator && group.entries.iter().any(|entry| entry.id == 1)
                })
            })
    );

    let mut cancel_snapshot = sample_dpos_snapshot_with_undelegations();
    cancel_snapshot.undelegations_v2.clear();
    cancel_snapshot.undelegation_v2_last_ids.clear();
    update_dpos_claim_gas_snapshot(
        &mut cancel_snapshot,
        &DposTransaction::UndelegateV2 {
            delegator,
            validator,
            amount: u256_to_big_endian(U256::from(10_000u64)),
        },
    )
    .unwrap();
    assert!(
        cancel_snapshot
            .undelegations_v2
            .get(&delegator)
            .is_some_and(|groups| {
                groups.iter().any(|group| {
                    group.validator == validator
                        && group.entries.iter().any(|entry| {
                            entry.id == 1 && entry.amount.as_u256() == U256::from(10_000u64)
                        })
                })
            })
    );
    let cancel_item_count_before =
        dpos_claim_all_rewards_item_count(&cancel_snapshot, delegator, None).unwrap();
    assert_eq!(cancel_item_count_before, 0);
    update_dpos_claim_gas_snapshot(
        &mut cancel_snapshot,
        &DposTransaction::CancelUndelegateV2 {
            delegator,
            validator,
            id: 1,
        },
    )
    .unwrap();
    assert_eq!(
        cancel_snapshot
            .delegations
            .get(&validator)
            .and_then(|delegations| delegations.get(&delegator))
            .expect("delegation was not restored")
            .as_u256(),
        U256::from(10_000u64)
    );
    assert_eq!(
        dpos_claim_all_rewards_item_count(&cancel_snapshot, delegator, None).unwrap(),
        1
    );
    let claim_all_gas = dpos_transaction_required_gas(
        &DposTransaction::ClaimAllRewards {
            delegator,
            batch: None,
        },
        10.into(),
        u64::MAX.into(),
        final_chain.dpos_cornus_period,
        Some(&cancel_snapshot),
    )
    .unwrap();
    assert_eq!(
        claim_all_gas.as_u64(),
        DPOS_CLAIM_REWARDS_GAS + DPOS_BATCH_GET_REWARDS_GAS
    );

    drop(final_chain);
    let _ = std::fs::remove_dir_all(path);
}
