use super::*;

#[test]
fn finalize_block_supports_undelegation_v1_confirm_locked_is_contract_failure() {
    let path = temp_db_path("finalize-dpos-undelegate-v1-confirm-locked");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let validator = [0x72; 20];
    let signing_key = SigningKey::from_slice(&[35u8; 32]).unwrap();
    let rewards_config = FinalChainRewardsConfig {
        cornus_period: 0.into(),
        cornus_delegation_locking_period: 10,
        cacti_period: u64::MAX.into(),
        ..Default::default()
    };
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
    let period_one = 1u64;
    let period_two = 2u64;
    let period_one_block = signed_pbft_block(&signing_key, period_one, 191);
    let period_two_block = signed_pbft_block(&signing_key, period_two, 192);
    let undelegate_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xD7,
        sender: validator,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 0,
        value: U256::zero(),
        gas_price: U256::zero(),
        gas_limit: 100_000,
        data: undelegate_input(validator, U256::from(4_000u64)),
        rlp: vec![0xc1, 0xd7],
    });
    let confirm_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xD8,
        sender: validator,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 1,
        value: U256::zero(),
        gas_price: U256::zero(),
        gas_limit: 100_000,
        data: confirm_undelegate_input(validator),
        rlp: vec![0xc1, 0xd8],
    });
    write_period_data(
        &storage,
        period_one,
        &period_one_block,
        std::slice::from_ref(&undelegate_tx.rlp),
    );
    write_period_data(
        &storage,
        period_two,
        &period_two_block,
        std::slice::from_ref(&confirm_tx.rlp),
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
        genesis_dpos_config,
        rewards_config.clone(),
    )
    .unwrap();

    let (_header_rlp, receipts) = final_chain
        .finalize_block(period_one_block, vec![undelegate_tx.clone()], vec![])
        .unwrap();
    let period_one_gas =
        expected_native_contract_tx_gas(&final_chain, period_one.into(), &undelegate_tx);
    assert_eq!(
        receipt_fields(&receipts[0]),
        (1, period_one_gas, period_one_gas)
    );

    let (_header_rlp, receipts) = final_chain
        .finalize_block(period_two_block, vec![confirm_tx.clone()], vec![])
        .unwrap();
    let period_two_gas =
        expected_native_contract_tx_gas(&final_chain, period_two.into(), &confirm_tx);
    assert_eq!(
        receipt_fields(&receipts[0]),
        (0, period_two_gas, period_two_gas)
    );
    assert!(receipt_logs(&receipts[0]).is_empty());

    let snapshot = final_chain.dpos_snapshot(period_two.into()).unwrap();
    assert_eq!(snapshot.undelegations.len(), 1);
    assert_eq!(snapshot.undelegations.get(&validator).unwrap().len(), 1);

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalize_block_supports_undelegation_v1_confirm_lifecycle() {
    let path = temp_db_path("finalize-dpos-undelegate-v1-confirm");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let validator = [0x73; 20];
    let signing_key = SigningKey::from_slice(&[36u8; 32]).unwrap();
    let rewards_config = FinalChainRewardsConfig {
        cornus_period: 0.into(),
        cornus_delegation_locking_period: 1,
        cacti_period: u64::MAX.into(),
        ..Default::default()
    };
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
    let period_one = 1u64;
    let period_two = 2u64;
    let period_one_block = signed_pbft_block(&signing_key, period_one, 201);
    let period_two_block = signed_pbft_block(&signing_key, period_two, 202);
    let undelegate_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xD9,
        sender: validator,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 0,
        value: U256::zero(),
        gas_price: U256::zero(),
        gas_limit: 100_000,
        data: undelegate_input(validator, U256::from(3_000u64)),
        rlp: vec![0xc1, 0xd9],
    });
    let confirm_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xDA,
        sender: validator,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 1,
        value: U256::zero(),
        gas_price: U256::zero(),
        gas_limit: 100_000,
        data: confirm_undelegate_input(validator),
        rlp: vec![0xc1, 0xda],
    });
    write_period_data(
        &storage,
        period_one,
        &period_one_block,
        std::slice::from_ref(&undelegate_tx.rlp),
    );
    write_period_data(
        &storage,
        period_two,
        &period_two_block,
        std::slice::from_ref(&confirm_tx.rlp),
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
        genesis_dpos_config,
        rewards_config.clone(),
    )
    .unwrap();

    let (_header_rlp, receipts) = final_chain
        .finalize_block(period_one_block, vec![undelegate_tx.clone()], vec![])
        .unwrap();
    let period_one_gas =
        expected_native_contract_tx_gas(&final_chain, period_one.into(), &undelegate_tx);
    assert_eq!(
        receipt_fields(&receipts[0]),
        (1, period_one_gas, period_one_gas)
    );
    assert_eq!(
        balance_of(&final_chain, DPOS_CONTRACT_ADDRESS),
        U256::from(20_000u64)
    );

    let (_header_rlp, receipts) = final_chain
        .finalize_block(period_two_block, vec![confirm_tx.clone()], vec![])
        .unwrap();
    let period_two_gas =
        expected_native_contract_tx_gas(&final_chain, period_two.into(), &confirm_tx);
    assert_eq!(
        receipt_fields(&receipts[0]),
        (1, period_two_gas, period_two_gas)
    );
    let logs = receipt_logs(&receipts[0]);
    assert_eq!(logs.len(), 1);
    assert_dpos_amount_log(
        &logs[0],
        DPOS_UNDELEGATE_CONFIRMED_TOPIC,
        vec![address_topic(validator), address_topic(validator)],
        U256::from(3_000u64),
    );
    assert_eq!(
        balance_of(&final_chain, DPOS_CONTRACT_ADDRESS),
        U256::from(17_000u64)
    );
    let snapshot = final_chain.dpos_snapshot(period_two.into()).unwrap();
    assert!(!snapshot.undelegations.contains_key(&validator));

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalize_block_supports_undelegation_v1_cancel_missing_validator_is_contract_failure() {
    let path = temp_db_path("finalize-dpos-undelegate-v1-cancel-missing-validator");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let validator = [0x74; 20];
    let missing_validator = [0x75; 20];
    let signing_key = SigningKey::from_slice(&[37u8; 32]).unwrap();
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
    let period_block = signed_pbft_block(&signing_key, period, 211);
    let cancel_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xDB,
        sender: validator,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 0,
        value: U256::zero(),
        gas_price: U256::zero(),
        gas_limit: 100_000,
        data: cancel_undelegate_input(missing_validator),
        rlp: vec![0xc1, 0xdb],
    });
    write_period_data(
        &storage,
        period,
        &period_block,
        std::slice::from_ref(&cancel_tx.rlp),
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

    let (_header_rlp, receipts) = final_chain
        .finalize_block(period_block, vec![cancel_tx.clone()], vec![])
        .unwrap();
    let cancel_gas = expected_native_contract_tx_gas(&final_chain, period.into(), &cancel_tx);
    assert_eq!(receipt_fields(&receipts[0]), (0, cancel_gas, cancel_gas));
    assert!(receipt_logs(&receipts[0]).is_empty());
    assert_eq!(
        balance_of(&final_chain, DPOS_CONTRACT_ADDRESS),
        U256::from(10_000u64)
    );
    assert_eq!(
        balance_of(&final_chain, validator),
        U256::from(1_000_000u64)
    );

    let mut snapshot = final_chain.dpos_snapshot(period.into()).unwrap();
    create_undelegation(
        &mut snapshot,
        validator,
        missing_validator,
        stored_amount(U256::from(1_000u64)),
        period,
    )
    .unwrap();
    let snapshot_before = snapshot.clone();
    let mut accounts = HashMap::new();
    let outcome = final_chain
        .apply_dpos_cancel_undelegate(&mut snapshot, &mut accounts, validator, missing_validator)
        .unwrap();
    assert_eq!(outcome.status_code, 0);
    assert_eq!(snapshot, snapshot_before);
    assert!(accounts.is_empty());

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalize_block_supports_undelegation_v1_cancel_lifecycle() {
    let path = temp_db_path("finalize-dpos-undelegate-v1-cancel");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let validator = [0x76; 20];
    let signing_key = SigningKey::from_slice(&[38u8; 32]).unwrap();
    let rewards_config = FinalChainRewardsConfig {
        cornus_period: 0.into(),
        ..Default::default()
    };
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
    let period_one = 1u64;
    let period_two = 2u64;
    let period_one_block = signed_pbft_block(&signing_key, period_one, 221);
    let period_two_block = signed_pbft_block(&signing_key, period_two, 222);
    let undelegate_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xDC,
        sender: validator,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 0,
        value: U256::zero(),
        gas_price: U256::zero(),
        gas_limit: 100_000,
        data: undelegate_input(validator, U256::from(4_000u64)),
        rlp: vec![0xc1, 0xdc],
    });
    let cancel_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xDD,
        sender: validator,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 1,
        value: U256::zero(),
        gas_price: U256::zero(),
        gas_limit: 100_000,
        data: cancel_undelegate_input(validator),
        rlp: vec![0xc1, 0xdd],
    });
    write_period_data(
        &storage,
        period_one,
        &period_one_block,
        std::slice::from_ref(&undelegate_tx.rlp),
    );
    write_period_data(
        &storage,
        period_two,
        &period_two_block,
        std::slice::from_ref(&cancel_tx.rlp),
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
        genesis_dpos_config,
        rewards_config,
    )
    .unwrap();

    let (_header_rlp, receipts) = final_chain
        .finalize_block(period_one_block, vec![undelegate_tx.clone()], vec![])
        .unwrap();
    let period_one_gas =
        expected_native_contract_tx_gas(&final_chain, period_one.into(), &undelegate_tx);
    assert_eq!(
        receipt_fields(&receipts[0]),
        (1, period_one_gas, period_one_gas)
    );

    let (_header_rlp, receipts) = final_chain
        .finalize_block(period_two_block, vec![cancel_tx.clone()], vec![])
        .unwrap();
    let period_two_gas =
        expected_native_contract_tx_gas(&final_chain, period_two.into(), &cancel_tx);
    assert_eq!(
        receipt_fields(&receipts[0]),
        (1, period_two_gas, period_two_gas)
    );
    let logs = receipt_logs(&receipts[0]);
    assert_eq!(logs.len(), 1);
    assert_dpos_amount_log(
        &logs[0],
        DPOS_UNDELEGATE_CANCELED_TOPIC,
        vec![address_topic(validator), address_topic(validator)],
        U256::from(4_000u64),
    );
    assert_single_delegation(
        &final_chain,
        period_two,
        validator,
        validator,
        U256::from(10_000u64),
        U256::zero(),
    );
    let pending = final_chain
        .call(dpos_call_request(
            period_two,
            get_undelegations_input(validator, 0),
        ))
        .unwrap();
    assert_eq!(pending.gas_used.as_u64(), DPOS_BATCH_GET_REWARDS_GAS);
    assert_eq!(
        u256_from_big_endian(&pending.code_retval[32..64]),
        U256::one()
    );
    assert_eq!(
        u256_from_big_endian(&pending.code_retval[64..96]),
        U256::zero()
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}
