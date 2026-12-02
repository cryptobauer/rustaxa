use super::*;

#[test]
fn decode_dpos_snapshot_rlp_rejects_ambiguous_older_same_validator_history() {
    let storage_path = temp_db_path("legacy-redelegate-markerless");
    let storage = Arc::new(Storage::new(Config::new(storage_path.clone())).unwrap());
    let delegator = [0x11; 20];
    let validator = [0x22; 20];
    let snapshot = sample_dpos_snapshot_with_undelegations();
    let legacy_snapshot = encode_legacy_dpos_snapshot_with_undelegations(&snapshot);
    let decoded_snapshot = decode_dpos_snapshot_rlp(&legacy_snapshot).unwrap();
    assert!(!decoded_snapshot.redelegate_same_validator_history_complete);
    let mut decoded_snapshot =
        decode_dpos_snapshot_rlp(&encode_dpos_snapshot_rlp(&decoded_snapshot).unwrap()).unwrap();
    assert!(!decoded_snapshot.redelegate_same_validator_history_complete);
    assert!(
        !decoded_snapshot
            .redelegate_same_validator_corruption
            .contains(&validator)
    );
    let rewards_config = FinalChainRewardsConfig {
        fix_redelegate_block_num: 10.into(),
        ..Default::default()
    };
    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        0.into(),
        0,
        vec![genesis_account(DPOS_CONTRACT_ADDRESS, U256::from(1_000u64))],
        vec![],
        GenesisDposConfig {
            eligibility_balance_threshold: DposTokenAmount::from(U256::zero()),
            vote_eligibility_balance_step: DposTokenAmount::from(U256::from(10_000u64)),
            validator_maximum_stake: DposTokenAmount::zero(),
            ..Default::default()
        },
        rewards_config,
    )
    .unwrap();
    let mut accounts = final_chain.current_account_snapshot().unwrap();
    let snapshot_before = decoded_snapshot.clone();
    let accounts_before = accounts.clone();
    let err = final_chain
        .apply_dpos_redelegate(
            &mut decoded_snapshot,
            &mut accounts,
            delegator,
            validator,
            validator,
            u256_to_big_endian(U256::zero()),
            1u64.into(),
        )
        .unwrap_err();
    assert!(err.to_string().contains("graph history is incomplete"));
    assert_eq!(decoded_snapshot, snapshot_before);
    assert_eq!(accounts, accounts_before);
    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(storage_path);
}

#[test]
fn call_reads_dpos_validator_pages_in_legacy_order() {
    let path = temp_db_path("dpos-validator-pages");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let first_validator = [0x30; 20];
    let second_validator = [0x10; 20];
    let third_validator = [0x20; 20];
    let first_owner = [0x41; 20];
    let second_owner = [0x42; 20];

    let final_chain = new_final_chain_with_dpos(
        storage.clone(),
        vec![
            genesis_validator_with_metadata(
                first_validator,
                U256::from(10_000u64),
                first_owner,
                100,
                "first",
                "first endpoint",
            ),
            genesis_validator_with_metadata(
                second_validator,
                U256::from(10_000u64),
                second_owner,
                200,
                "second",
                "second endpoint",
            ),
            genesis_validator_with_metadata(
                third_validator,
                U256::from(10_000u64),
                first_owner,
                300,
                "third",
                "third endpoint",
            ),
        ],
        U256::from(1_000u64),
        U256::from(1_000u64),
        U256::from(30_000u64),
    );

    let all_validators = final_chain
        .call(dpos_call_request(0, get_validators_input(0)))
        .unwrap();
    assert_eq!(all_validators.gas_used.as_u64(), 15_000);
    assert_eq!(
        validator_page_addresses(&all_validators.code_retval),
        (
            vec![first_validator, second_validator, third_validator],
            true
        )
    );

    let out_of_range = final_chain
        .call(dpos_call_request(0, get_validators_input(1)))
        .unwrap();
    assert_eq!(out_of_range.gas_used.as_u64(), 5_000);
    assert_eq!(
        validator_page_addresses(&out_of_range.code_retval),
        (vec![], true)
    );

    let owner_validators = final_chain
        .call(dpos_call_request(
            0,
            get_validators_for_input(first_owner, 0),
        ))
        .unwrap();
    assert_eq!(owner_validators.gas_used.as_u64(), 100_000);
    assert_eq!(
        validator_page_addresses(&owner_validators.code_retval),
        (vec![first_validator, third_validator], true)
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn validator_page_calls_preserve_legacy_paging_decode_and_corruption_rules() {
    let path = temp_db_path("validator-page-call-parity");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let first_owner = [0xa1; 20];
    let second_owner = [0xa2; 20];
    let validators = (1u8..=22)
        .map(|index| {
            let owner = if index % 2 == 0 {
                first_owner
            } else {
                second_owner
            };
            genesis_validator_with_metadata(
                [index; 20],
                U256::from(10_000u64),
                owner,
                u16::from(index),
                &format!("validator {index}"),
                &format!("endpoint {index}"),
            )
        })
        .collect::<Vec<_>>();
    let dpos_config = GenesisDposConfig {
        eligibility_balance_threshold: DposTokenAmount::from(U256::from(1_000u64)),
        vote_eligibility_balance_step: DposTokenAmount::from(U256::from(1_000u64)),
        validator_maximum_stake: DposTokenAmount::from(U256::from(30_000u64)),
        ..Default::default()
    };
    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        1_000_000.into(),
        0,
        vec![],
        validators.clone(),
        dpos_config.clone(),
        FinalChainRewardsConfig {
            cornus_period: 1.into(),
            ..Default::default()
        },
    )
    .unwrap();

    let first_page = final_chain
        .call(dpos_call_request(0, get_validators_input(0)))
        .unwrap();
    assert_eq!(first_page.gas_used.as_u64(), 100_000);
    assert_eq!(
        u256_from_big_endian(&first_page.code_retval[96..128]),
        U256::from(640u64),
        "the first tuple offset is relative to the element-head start"
    );
    let first_payload_start = 96usize + 640;
    assert_eq!(
        &first_page.code_retval[first_payload_start + 12..first_payload_start + 32],
        &[1; 20],
        "raw legacy ABI bytes must locate the first validator independently of the decoder"
    );
    assert_eq!(
        validator_page_addresses(&first_page.code_retval),
        ((1u8..=20).map(|index| [index; 20]).collect(), false)
    );
    let partial_page = final_chain
        .call(dpos_call_request(0, get_validators_input(1)))
        .unwrap();
    assert_eq!(partial_page.gas_used.as_u64(), 10_000);
    assert_eq!(
        u256_from_big_endian(&partial_page.code_retval[96..128]),
        U256::from(64u64)
    );
    assert_eq!(
        validator_page_addresses(&partial_page.code_retval),
        (vec![[21; 20], [22; 20]], true)
    );
    let out_of_range = final_chain
        .call(dpos_call_request(0, get_validators_input(2)))
        .unwrap();
    assert_eq!(out_of_range.gas_used.as_u64(), 5_000);
    assert_eq!(
        validator_page_addresses(&out_of_range.code_retval),
        (vec![], true)
    );

    let owner_page = final_chain
        .call(dpos_call_request(
            0,
            get_validators_for_input(first_owner, 0),
        ))
        .unwrap();
    assert_eq!(owner_page.gas_used.as_u64(), 100_000);
    assert_eq!(
        validator_page_addresses(&owner_page.code_retval),
        (
            (2u8..=22).step_by(2).map(|index| [index; 20]).collect(),
            true,
        )
    );
    let empty_owner_page = final_chain
        .call(dpos_call_request(
            0,
            get_validators_for_input([0xff; 20], 0),
        ))
        .unwrap();
    assert_eq!(empty_owner_page.gas_used.as_u64(), 100_000);
    assert_eq!(
        validator_page_addresses(&empty_owner_page.code_retval),
        (vec![], true)
    );

    let overflow_batch = 0xcccc_cccdu32;
    let mut overflow_input = get_validators_input(overflow_batch);
    overflow_input[4] = 0x77;
    overflow_input.extend_from_slice(&[0xee; 17]);
    let overflow_page = final_chain
        .call(dpos_call_request(0, overflow_input))
        .unwrap();
    assert_eq!(overflow_page.gas_used.as_u64(), 5_000);
    assert_eq!(
        validator_page_addresses(&overflow_page.code_retval),
        ((5u8..=22).map(|index| [index; 20]).collect(), true)
    );
    let mut overflow_owner_input = get_validators_for_input(first_owner, overflow_batch);
    overflow_owner_input[4] = 0x66;
    overflow_owner_input[36] = 0x55;
    overflow_owner_input.extend_from_slice(&[0xdd; 9]);
    let overflow_owner_page = final_chain
        .call(dpos_call_request(0, overflow_owner_input))
        .unwrap();
    assert_eq!(overflow_owner_page.gas_used.as_u64(), 100_000);
    assert_eq!(
        validator_page_addresses(&overflow_owner_page.code_retval),
        (
            (10u8..=22).step_by(2).map(|index| [index; 20]).collect(),
            true,
        )
    );

    let malformed = final_chain
        .call(dpos_call_request(0, DPOS_GET_VALIDATORS_SELECTOR.to_vec()))
        .unwrap();
    assert_eq!(malformed.gas_used.as_u64(), 0);
    assert!(!malformed.code_err.is_empty());
    let malformed_for = final_chain
        .call(dpos_call_request(
            0,
            DPOS_GET_VALIDATORS_FOR_SELECTOR.to_vec(),
        ))
        .unwrap();
    assert_eq!(malformed_for.gas_used.as_u64(), 0);
    assert!(!malformed_for.code_err.is_empty());
    let mut pre_cornus_value = dpos_call_request(0, get_validators_input(0));
    pre_cornus_value.value = U256::one().into();
    assert_eq!(final_chain.call(pre_cornus_value).unwrap().code_err, "");

    let mut snapshot = final_chain.dpos_snapshot(0.into()).unwrap();
    let mut empty_snapshot = snapshot.clone();
    empty_snapshot.validator_order.clear();
    let empty_page = final_chain
        .encode_dpos_validators_from_snapshot(&empty_snapshot, 0u32, 0.into())
        .unwrap();
    assert_eq!(
        validator_page_addresses(&empty_page),
        (Vec::<[u8; 20]>::new(), true)
    );
    assert_eq!(
        dpos_transaction_required_gas(
            &DposTransaction::GetValidators(Ok(0)),
            0.into(),
            u64::MAX.into(),
            1u64.into(),
            Some(&empty_snapshot),
        )
        .unwrap()
        .as_u64(),
        DPOS_BATCH_GET_REWARDS_GAS
    );
    snapshot
        .total_stakes
        .insert([2; 20], stored_amount(U256::zero()));
    snapshot
        .commission_rewards
        .insert([2; 20], stored_amount(U256::zero()));
    let delegators = snapshot
        .delegations
        .remove(&[2; 20])
        .unwrap_or_default()
        .into_keys()
        .collect::<Vec<_>>();
    for delegator in delegators {
        remove_delegator_validator(&mut snapshot.delegator_validators, delegator, [2; 20]);
        snapshot
            .reward_reference_graph
            .delete_cursor(&[2; 20], &delegator)
            .unwrap();
    }
    snapshot.delegation_reward_cursors.remove(&[2; 20]);
    remove_dpos_validator(&mut snapshot, [2; 20], false).unwrap();
    assert_eq!(snapshot.validator_order[1], [22; 20]);
    assert_eq!(snapshot.validator_order.len(), 21);
    let swapped_page = final_chain
        .encode_dpos_validators_from_snapshot(&snapshot, 0u32, 0.into())
        .unwrap();
    assert_eq!(validator_page_addresses(&swapped_page).0[1], [22; 20]);
    let restarted_snapshot =
        decode_dpos_snapshot_rlp(&encode_dpos_snapshot_rlp(&snapshot).unwrap()).unwrap();
    let restarted_page = final_chain
        .encode_dpos_validators_from_snapshot(&restarted_snapshot, 0u32, 0.into())
        .unwrap();
    assert_eq!(restarted_page, swapped_page);

    let mut corrupt_snapshot = restarted_snapshot;
    corrupt_snapshot.validator_metadata.remove(&[1; 20]);
    let corruption = final_chain
        .encode_dpos_validators_from_snapshot(&corrupt_snapshot, 0u32, 0.into())
        .unwrap_err();
    assert!(corruption.to_string().contains("missing metadata"));

    let cornus_path = temp_db_path("validator-page-call-cornus");
    let cornus_storage = Arc::new(Storage::new(Config::new(cornus_path.clone())).unwrap());
    let cornus_chain = FinalChain::new_with_rewards_config(
        cornus_storage.clone(),
        1_000_000.into(),
        0,
        vec![],
        validators,
        dpos_config,
        FinalChainRewardsConfig {
            cornus_period: 0.into(),
            ..Default::default()
        },
    )
    .unwrap();
    let mut nonpayable = dpos_call_request(0, DPOS_GET_VALIDATORS_FOR_SELECTOR.to_vec());
    nonpayable.value = U256::one().into();
    let nonpayable = cornus_chain.call(nonpayable).unwrap();
    assert_eq!(nonpayable.gas_used.as_u64(), 0);
    assert_eq!(nonpayable.code_err, "DPoS method is not payable");

    drop(final_chain);
    drop(storage);
    drop(cornus_chain);
    drop(cornus_storage);
    let _ = std::fs::remove_dir_all(path);
    let _ = std::fs::remove_dir_all(cornus_path);
}
