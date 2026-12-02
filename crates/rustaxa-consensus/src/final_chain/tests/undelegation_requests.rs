use super::*;

#[test]
fn finalize_block_undelegate_v2_corrupt_stake_underflow_is_hard_error() {
    let path = temp_db_path("finalize-dpos-undelegate-v2-corrupt-stake");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let validator = [0x5D; 20];
    let genesis_dpos_config = GenesisDposConfig {
        eligibility_balance_threshold: DposTokenAmount::from(U256::from(1_000u64)),
        vote_eligibility_balance_step: DposTokenAmount::from(U256::from(1_000u64)),
        validator_maximum_stake: DposTokenAmount::from(U256::from(30_000u64)),
        minimum_deposit: DposTokenAmount::zero(),
        commission_change_delta: 0,
        commission_change_frequency: 0,
        delegation_delay: 0,
        dag_vdf_sortition_total_vote_count_until_period: 0.into(),
    };
    let signing_key = SigningKey::from_slice(&[35u8; 32]).unwrap();
    let period_one_block = signed_pbft_block(&signing_key, 1, 180);
    let gas_price = U256::from(1u64);
    let transfer_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xF4,
        sender: validator,
        receiver: Some([0xAB; 20]),
        nonce: 0,
        value: U256::from(10u64),
        gas_price,
        gas_limit: intrinsic_gas(&[], false).unwrap(),
        data: vec![],
        rlp: vec![0xc1, 0xf4],
    });
    write_period_data(
        &storage,
        1,
        &period_one_block,
        std::slice::from_ref(&transfer_tx.rlp),
    );
    let final_chain = FinalChain::new(
        storage.clone(),
        200_000.into(),
        0,
        vec![genesis_account(validator, U256::from(1_000_000u64))],
        vec![genesis_validator(validator, U256::from(3_000u64))],
        genesis_dpos_config,
    )
    .unwrap();
    final_chain
        .finalize_block(period_one_block, vec![transfer_tx], vec![])
        .unwrap();

    let mut snapshot = final_chain.dpos_snapshot(1.into()).unwrap();
    snapshot
        .total_stakes
        .insert(validator, stored_amount(U256::from(1_000u64)));
    final_chain
        .insert_dpos_snapshot(1.into(), snapshot)
        .unwrap();
    let pre_fail_validator = final_chain.account(validator).unwrap().unwrap();
    let pre_fail_validator_balance = *pre_fail_validator.balance.as_u256();
    let pre_fail_contract_balance = balance_of(&final_chain, DPOS_CONTRACT_ADDRESS);

    let period_two_block = signed_pbft_block(&signing_key, 2, 181);
    let undelegate_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xF4,
        sender: validator,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 1,
        value: U256::zero(),
        gas_price,
        gas_limit: 100_000,
        data: undelegate_v2_input(validator, U256::from(1_500u64)),
        rlp: vec![0xc1, 0xf4],
    });
    write_period_data(
        &storage,
        2,
        &period_two_block,
        std::slice::from_ref(&undelegate_tx.rlp),
    );
    let error = final_chain
        .finalize_block(period_two_block, vec![undelegate_tx], vec![])
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("stake underflows on undelegate V2")
    );
    let post_fail_validator = final_chain.account(validator).unwrap().unwrap();
    assert_eq!(post_fail_validator.nonce, pre_fail_validator.nonce);
    assert_eq!(
        *post_fail_validator.balance.as_u256(),
        pre_fail_validator_balance
    );
    assert_eq!(
        balance_of(&final_chain, DPOS_CONTRACT_ADDRESS),
        pre_fail_contract_balance
    );
    let post_fail_snapshot = final_chain.dpos_snapshot(1.into()).unwrap();
    assert_eq!(
        post_fail_snapshot
            .total_stakes
            .get(&validator)
            .unwrap()
            .as_u256(),
        U256::from(1_000u64)
    );
    assert_eq!(
        u256_from_big_endian(
            &post_fail_snapshot
                .delegations
                .get(&validator)
                .unwrap()
                .get(&validator)
                .unwrap()
                .to_snapshot_bytes(),
        ),
        U256::from(3_000u64)
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalize_block_supports_undelegation_v2_confirm_lifecycle() {
    let path = temp_db_path("finalize-dpos-undelegate-v2-confirm");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let validator = [0x61; 20];
    let signing_key = SigningKey::from_slice(&[21u8; 32]).unwrap();
    let genesis_dpos_config = GenesisDposConfig {
        eligibility_balance_threshold: DposTokenAmount::from(U256::from(1_000u64)),
        vote_eligibility_balance_step: DposTokenAmount::from(U256::from(1_000u64)),
        validator_maximum_stake: DposTokenAmount::from(U256::from(30_000u64)),
        minimum_deposit: DposTokenAmount::zero(),
        commission_change_delta: 0,
        commission_change_frequency: 0,
        delegation_delay: 0,
        dag_vdf_sortition_total_vote_count_until_period: 0.into(),
    };
    let rewards_config = FinalChainRewardsConfig {
        cornus_period: 0.into(),
        cornus_delegation_locking_period: 2,
        cacti_period: u64::MAX.into(),
        ..Default::default()
    };
    let period_one = 1u64;
    let period_one_block = signed_pbft_block(&signing_key, period_one, 161);
    let undelegate_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xC1,
        sender: validator,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 0,
        value: U256::zero(),
        gas_price: U256::zero(),
        gas_limit: 100_000,
        data: undelegate_v2_input(validator, U256::from(3_000u64)),
        rlp: vec![0xc1, 0xc1],
    });
    write_period_data(
        &storage,
        period_one,
        &period_one_block,
        std::slice::from_ref(&undelegate_tx.rlp),
    );
    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        200_000.into(),
        0,
        vec![
            genesis_account(validator, U256::from(1_000_000u64)),
            genesis_account(DPOS_CONTRACT_ADDRESS, U256::from(10_000u64)),
        ],
        vec![genesis_validator(validator, U256::from(10_000u64))],
        genesis_dpos_config.clone(),
        rewards_config.clone(),
    )
    .unwrap();

    let (_header_rlp, receipts) = final_chain
        .finalize_block(period_one_block, vec![undelegate_tx.clone()], vec![])
        .unwrap();
    let undelegate_tx_gas =
        expected_native_contract_tx_gas(&final_chain, period_one.into(), &undelegate_tx);

    assert_eq!(
        receipt_fields(&receipts[0]),
        (1, undelegate_tx_gas, undelegate_tx_gas)
    );
    let logs = receipt_logs(&receipts[0]);
    assert_eq!(logs.len(), 1);
    assert_dpos_amount_log(
        &logs[0],
        DPOS_UNDELEGATED_V2_TOPIC,
        vec![
            address_topic(validator),
            address_topic(validator),
            u64_topic(1),
        ],
        U256::from(3_000u64),
    );
    assert_single_delegation(
        &final_chain,
        period_one,
        validator,
        validator,
        U256::from(7_000u64),
        U256::zero(),
    );
    let pending = final_chain
        .call(dpos_call_request(
            period_one,
            get_undelegations_v2_input(validator, 0),
        ))
        .unwrap();
    assert_eq!(pending.gas_used.as_u64(), 20_000);
    assert_eq!(
        u256_from_big_endian(&pending.code_retval[32..64]),
        U256::one()
    );
    assert_eq!(
        u256_from_big_endian(&pending.code_retval[64..96]),
        U256::one()
    );
    assert_eq!(
        u256_from_big_endian(&pending.code_retval[96..128]),
        U256::from(3_000u64)
    );
    assert_eq!(
        u256_from_big_endian(&pending.code_retval[128..160]),
        U256::from(3u64)
    );
    assert_eq!(&pending.code_retval[172..192], &validator);
    assert_eq!(
        u256_from_big_endian(&pending.code_retval[192..224]),
        U256::one()
    );
    assert_eq!(
        u256_from_big_endian(&pending.code_retval[224..256]),
        U256::one()
    );

    drop(final_chain);
    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        200_000.into(),
        0,
        vec![
            genesis_account(validator, U256::from(1_000_000u64)),
            genesis_account(DPOS_CONTRACT_ADDRESS, U256::from(10_000u64)),
        ],
        vec![genesis_validator(validator, U256::from(10_000u64))],
        genesis_dpos_config,
        rewards_config,
    )
    .unwrap();
    assert_eq!(
        final_chain
            .call(dpos_call_request(
                period_one,
                get_undelegation_v2_input(validator, validator, 1),
            ))
            .unwrap()
            .code_err,
        ""
    );

    let period_two = 2u64;
    let period_two_block = signed_pbft_block(&signing_key, period_two, 162);
    let locked_confirm_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xC2,
        sender: validator,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 1,
        value: U256::zero(),
        gas_price: U256::zero(),
        gas_limit: 100_000,
        data: confirm_undelegate_v2_input(validator, 1),
        rlp: vec![0xc1, 0xc2],
    });
    write_period_data(
        &storage,
        period_two,
        &period_two_block,
        std::slice::from_ref(&locked_confirm_tx.rlp),
    );
    let (_header_rlp, receipts) = final_chain
        .finalize_block(period_two_block, vec![locked_confirm_tx.clone()], vec![])
        .unwrap();
    let locked_confirm_tx_gas =
        expected_native_contract_tx_gas(&final_chain, period_two.into(), &locked_confirm_tx);
    assert_eq!(
        receipt_fields(&receipts[0]),
        (0, locked_confirm_tx_gas, locked_confirm_tx_gas)
    );
    assert!(receipt_logs(&receipts[0]).is_empty());

    let period_three = 3u64;
    let period_three_block = signed_pbft_block(&signing_key, period_three, 163);
    let confirm_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xC3,
        sender: validator,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 2,
        value: U256::zero(),
        gas_price: U256::zero(),
        gas_limit: 100_000,
        data: confirm_undelegate_v2_input(validator, 1),
        rlp: vec![0xc1, 0xc3],
    });
    write_period_data(
        &storage,
        period_three,
        &period_three_block,
        std::slice::from_ref(&confirm_tx.rlp),
    );
    let (_header_rlp, receipts) = final_chain
        .finalize_block(period_three_block, vec![confirm_tx.clone()], vec![])
        .unwrap();
    let confirm_tx_gas =
        expected_native_contract_tx_gas(&final_chain, period_three.into(), &confirm_tx);
    assert_eq!(
        receipt_fields(&receipts[0]),
        (1, confirm_tx_gas, confirm_tx_gas)
    );
    let logs = receipt_logs(&receipts[0]);
    assert_eq!(logs.len(), 1);
    assert_dpos_amount_log(
        &logs[0],
        DPOS_UNDELEGATE_CONFIRMED_V2_TOPIC,
        vec![
            address_topic(validator),
            address_topic(validator),
            u64_topic(1),
        ],
        U256::from(3_000u64),
    );
    assert_eq!(
        balance_of(&final_chain, DPOS_CONTRACT_ADDRESS),
        U256::from(17_000u64)
    );
    assert_eq!(
        balance_of(&final_chain, validator),
        U256::from(1_003_000u64)
    );
    let empty_page = final_chain
        .call(dpos_call_request(
            period_three,
            get_undelegations_v2_input(validator, 0),
        ))
        .unwrap();
    assert_eq!(empty_page.gas_used.as_u64(), 0);
    assert_eq!(
        u256_from_big_endian(&empty_page.code_retval[64..96]),
        U256::zero()
    );
    let missing = final_chain
        .call(dpos_call_request(
            period_three,
            get_undelegation_v2_input(validator, validator, 1),
        ))
        .unwrap();
    assert_eq!(missing.code_err, "Undelegation does not exist");

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalize_block_supports_undelegation_v1_duplicate_is_contract_failure() {
    let path = temp_db_path("finalize-dpos-undelegate-v1-duplicate");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let validator = [0x71; 20];
    let signing_key = SigningKey::from_slice(&[34u8; 32]).unwrap();
    let genesis_dpos_config = GenesisDposConfig {
        eligibility_balance_threshold: DposTokenAmount::from(U256::from(1_000u64)),
        vote_eligibility_balance_step: DposTokenAmount::from(U256::from(1_000u64)),
        validator_maximum_stake: DposTokenAmount::from(U256::from(30_000u64)),
        minimum_deposit: DposTokenAmount::zero(),
        commission_change_delta: 0,
        commission_change_frequency: 0,
        delegation_delay: 0,
        dag_vdf_sortition_total_vote_count_until_period: 0.into(),
    };
    let period = 1u64;
    let pbft_block = signed_pbft_block(&signing_key, period, 181);
    let duplicate_amount = U256::from(1_000u64);
    let first_undelegate = test_transaction(TestTransactionInput {
        hash_byte: 0xD5,
        sender: validator,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 0,
        value: U256::zero(),
        gas_price: U256::zero(),
        gas_limit: 100_000,
        data: undelegate_input(validator, U256::from(3_000u64)),
        rlp: vec![0xc1, 0xd5],
    });
    let second_undelegate = test_transaction(TestTransactionInput {
        hash_byte: 0xD6,
        sender: validator,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 1,
        value: U256::zero(),
        gas_price: U256::zero(),
        gas_limit: 100_000,
        data: undelegate_input(validator, duplicate_amount),
        rlp: vec![0xc1, 0xd6],
    });
    write_period_data(
        &storage,
        period,
        &pbft_block,
        &[first_undelegate.rlp.clone(), second_undelegate.rlp.clone()],
    );
    let final_chain = FinalChain::new(
        storage.clone(),
        200_000.into(),
        0,
        vec![genesis_account(validator, U256::from(1_000_000u64))],
        vec![genesis_validator(validator, U256::from(10_000u64))],
        genesis_dpos_config,
    )
    .unwrap();

    let first_gas = expected_native_contract_tx_gas(&final_chain, period.into(), &first_undelegate);
    let second_gas =
        expected_native_contract_tx_gas(&final_chain, period.into(), &second_undelegate);
    let (_header_rlp, receipts) = final_chain
        .finalize_block(
            pbft_block,
            vec![first_undelegate, second_undelegate],
            vec![],
        )
        .unwrap();

    assert_eq!(receipt_fields(&receipts[0]), (1, first_gas, first_gas));
    assert_eq!(
        receipt_fields(&receipts[1]),
        (0, second_gas, first_gas + second_gas)
    );
    let first_logs = receipt_logs(&receipts[0]);
    assert_eq!(first_logs.len(), 1);
    assert_dpos_amount_log(
        &first_logs[0],
        DPOS_UNDELEGATED_TOPIC,
        vec![address_topic(validator), address_topic(validator)],
        U256::from(3_000u64),
    );
    assert!(receipt_logs(&receipts[1]).is_empty());

    let snapshot = final_chain.dpos_snapshot(period.into()).unwrap();
    let pending = snapshot.undelegations.get(&validator).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].amount.as_u256(), U256::from(3_000u64));

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}
