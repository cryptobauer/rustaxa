use super::*;

#[test]
fn finalize_block_undelegate_to_missing_validator_is_contract_failure_and_rolls_back() {
    let path = temp_db_path("finalize-dpos-undelegate-missing-validator");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let period = 1u64;
    let delegator = [0x53; 20];
    let validator = [0x54; 20];
    let missing_validator = [0x55; 20];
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
    let signing_key = SigningKey::from_slice(&[30u8; 32]).unwrap();
    let pbft_block = signed_pbft_block(&signing_key, period, 155);
    let delegator_balance_before = U256::from(1_000_000u64);
    let gas_price = U256::from(2u64);
    let undelegate_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xEF,
        sender: delegator,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 0,
        value: U256::zero(),
        gas_price,
        gas_limit: 100_000,
        data: undelegate_input(missing_validator, U256::from(1_000u64)),
        rlp: vec![0xc1, 0xef],
    });

    write_period_data(
        &storage,
        period,
        &pbft_block,
        std::slice::from_ref(&undelegate_tx.rlp),
    );
    let final_chain = FinalChain::new(
        storage.clone(),
        200_000.into(),
        0,
        vec![genesis_account(delegator, delegator_balance_before)],
        vec![genesis_validator(validator, U256::from(10_000u64))],
        genesis_dpos_config,
    )
    .unwrap();

    let dpos_contract_balance_before = balance_of(&final_chain, DPOS_CONTRACT_ADDRESS);
    let (_header_rlp, receipts) = final_chain
        .finalize_block(pbft_block, vec![undelegate_tx.clone()], vec![])
        .unwrap();
    let tx_gas = expected_native_contract_tx_gas(&final_chain, period.into(), &undelegate_tx);

    assert_eq!(receipts.len(), 1);
    assert_eq!(receipt_fields(&receipts[0]), (0, tx_gas, tx_gas));
    assert!(receipt_logs(&receipts[0]).is_empty());
    assert_eq!(
        balance_of(&final_chain, DPOS_CONTRACT_ADDRESS),
        dpos_contract_balance_before
    );
    let delegator_account = final_chain.account(delegator).unwrap().unwrap();
    assert_eq!(delegator_account.nonce, 1);
    assert_eq!(
        *delegator_account.balance.as_u256(),
        delegator_balance_before - U256::from(tx_gas) * gas_price
    );
    let snapshot = final_chain.dpos_snapshot(period.into()).unwrap();
    let delegations = snapshot.delegations.get(&validator).unwrap();
    assert_eq!(
        snapshot.total_stakes.get(&validator).unwrap().as_u256(),
        U256::from(10_000u64)
    );
    assert_eq!(
        delegations.get(&validator).unwrap().as_u256(),
        U256::from(10_000u64)
    );
    assert_eq!(delegations.len(), 1);

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalize_block_undelegate_missing_delegation_is_contract_failure_and_rolls_back() {
    let path = temp_db_path("finalize-dpos-undelegate-missing-delegation");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let period = 1u64;
    let delegator = [0x56; 20];
    let validator = [0x57; 20];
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
    let signing_key = SigningKey::from_slice(&[31u8; 32]).unwrap();
    let pbft_block = signed_pbft_block(&signing_key, period, 156);
    let delegator_balance_before = U256::from(1_000_000u64);
    let gas_price = U256::from(2u64);
    let undelegate_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xF0,
        sender: delegator,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 0,
        value: U256::zero(),
        gas_price,
        gas_limit: 100_000,
        data: undelegate_input(validator, U256::from(500u64)),
        rlp: vec![0xc1, 0xf0],
    });

    write_period_data(
        &storage,
        period,
        &pbft_block,
        std::slice::from_ref(&undelegate_tx.rlp),
    );
    let final_chain = FinalChain::new(
        storage.clone(),
        200_000.into(),
        0,
        vec![genesis_account(delegator, delegator_balance_before)],
        vec![genesis_validator(validator, U256::from(5_000u64))],
        genesis_dpos_config,
    )
    .unwrap();

    let dpos_contract_balance_before = balance_of(&final_chain, DPOS_CONTRACT_ADDRESS);
    let (_header_rlp, receipts) = final_chain
        .finalize_block(pbft_block, vec![undelegate_tx.clone()], vec![])
        .unwrap();
    let tx_gas = expected_native_contract_tx_gas(&final_chain, period.into(), &undelegate_tx);

    assert_eq!(receipts.len(), 1);
    assert_eq!(receipt_fields(&receipts[0]), (0, tx_gas, tx_gas));
    assert!(receipt_logs(&receipts[0]).is_empty());
    assert_eq!(
        balance_of(&final_chain, DPOS_CONTRACT_ADDRESS),
        dpos_contract_balance_before
    );
    let delegator_account = final_chain.account(delegator).unwrap().unwrap();
    assert_eq!(delegator_account.nonce, 1);
    assert_eq!(
        *delegator_account.balance.as_u256(),
        delegator_balance_before - U256::from(tx_gas) * gas_price
    );
    let snapshot = final_chain.dpos_snapshot(period.into()).unwrap();
    let delegations = snapshot.delegations.get(&validator).unwrap();
    assert_eq!(
        snapshot.total_stakes.get(&validator).unwrap().as_u256(),
        U256::from(5_000u64)
    );
    assert_eq!(
        delegations.get(&validator).unwrap().as_u256(),
        U256::from(5_000u64)
    );
    assert!(delegations.get(&delegator).is_none());

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalize_block_undelegate_excess_amount_is_contract_failure_and_rolls_back() {
    let path = temp_db_path("finalize-dpos-undelegate-excess-amount");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let period = 1u64;
    let validator = [0x58; 20];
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
    let signing_key = SigningKey::from_slice(&[32u8; 32]).unwrap();
    let pbft_block = signed_pbft_block(&signing_key, period, 157);
    let validator_balance_before = U256::from(1_000_000u64);
    let gas_price = U256::from(2u64);
    let undelegate_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xF1,
        sender: validator,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 0,
        value: U256::zero(),
        gas_price,
        gas_limit: 100_000,
        data: undelegate_input(validator, U256::from(7_000u64)),
        rlp: vec![0xc1, 0xf1],
    });

    write_period_data(
        &storage,
        period,
        &pbft_block,
        std::slice::from_ref(&undelegate_tx.rlp),
    );
    let final_chain = FinalChain::new(
        storage.clone(),
        200_000.into(),
        0,
        vec![genesis_account(validator, validator_balance_before)],
        vec![genesis_validator(validator, U256::from(6_000u64))],
        genesis_dpos_config,
    )
    .unwrap();

    let dpos_contract_balance_before = balance_of(&final_chain, DPOS_CONTRACT_ADDRESS);
    let (_header_rlp, receipts) = final_chain
        .finalize_block(pbft_block, vec![undelegate_tx.clone()], vec![])
        .unwrap();
    let tx_gas = expected_native_contract_tx_gas(&final_chain, period.into(), &undelegate_tx);

    assert_eq!(receipts.len(), 1);
    assert_eq!(receipt_fields(&receipts[0]), (0, tx_gas, tx_gas));
    assert!(receipt_logs(&receipts[0]).is_empty());
    assert_eq!(
        balance_of(&final_chain, DPOS_CONTRACT_ADDRESS),
        dpos_contract_balance_before
    );
    let validator_account = final_chain.account(validator).unwrap().unwrap();
    assert_eq!(
        *validator_account.balance.as_u256(),
        validator_balance_before - U256::from(tx_gas) * gas_price
    );
    let snapshot_after = final_chain.dpos_snapshot(period.into()).unwrap();
    assert_eq!(
        snapshot_after
            .total_stakes
            .get(&validator)
            .unwrap()
            .as_u256(),
        U256::from(6_000u64)
    );
    assert_eq!(
        u256_from_big_endian(
            &snapshot_after
                .delegations
                .get(&validator)
                .unwrap()
                .get(&validator)
                .unwrap()
                .to_snapshot_bytes()
        ),
        U256::from(6_000u64)
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalize_block_undelegate_below_minimum_remainder_is_contract_failure_and_rolls_back() {
    let path = temp_db_path("finalize-dpos-undelegate-below-minimum-remainder");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let period = 1u64;
    let validator = [0x5A; 20];
    let minimum_deposit = U256::from(1_000u64);
    let genesis_dpos_config = GenesisDposConfig {
        eligibility_balance_threshold: DposTokenAmount::from(U256::from(1_000u64)),
        vote_eligibility_balance_step: DposTokenAmount::from(U256::from(1_000u64)),
        validator_maximum_stake: DposTokenAmount::from(U256::from(30_000u64)),
        minimum_deposit: DposTokenAmount::from(minimum_deposit),
        commission_change_delta: 0,
        commission_change_frequency: 0,
        delegation_delay: 0,
        dag_vdf_sortition_total_vote_count_until_period: 0.into(),
    };
    let signing_key = SigningKey::from_slice(&[33u8; 32]).unwrap();
    let pbft_block = signed_pbft_block(&signing_key, period, 158);
    let validator_balance_before = U256::from(1_000_000u64);
    let gas_price = U256::from(2u64);
    let undelegate_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xF2,
        sender: validator,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 0,
        value: U256::zero(),
        gas_price,
        gas_limit: 100_000,
        data: undelegate_input(validator, U256::from(2_500u64)),
        rlp: vec![0xc1, 0xf2],
    });

    write_period_data(
        &storage,
        period,
        &pbft_block,
        std::slice::from_ref(&undelegate_tx.rlp),
    );
    let final_chain = FinalChain::new(
        storage.clone(),
        200_000.into(),
        0,
        vec![genesis_account(validator, validator_balance_before)],
        vec![genesis_validator(validator, U256::from(3_000u64))],
        genesis_dpos_config,
    )
    .unwrap();

    let dpos_contract_balance_before = balance_of(&final_chain, DPOS_CONTRACT_ADDRESS);
    let (_header_rlp, receipts) = final_chain
        .finalize_block(pbft_block, vec![undelegate_tx.clone()], vec![])
        .unwrap();
    let tx_gas = expected_native_contract_tx_gas(&final_chain, period.into(), &undelegate_tx);

    assert_eq!(receipts.len(), 1);
    assert_eq!(receipt_fields(&receipts[0]), (0, tx_gas, tx_gas));
    assert!(receipt_logs(&receipts[0]).is_empty());
    assert_eq!(
        balance_of(&final_chain, DPOS_CONTRACT_ADDRESS),
        dpos_contract_balance_before
    );
    let validator_account = final_chain.account(validator).unwrap().unwrap();
    assert_eq!(
        *validator_account.balance.as_u256(),
        validator_balance_before - U256::from(tx_gas) * gas_price
    );
    let snapshot = final_chain.dpos_snapshot(period.into()).unwrap();
    assert_eq!(
        snapshot.total_stakes.get(&validator).unwrap().as_u256(),
        U256::from(3_000u64)
    );
    let delegations = snapshot.delegations.get(&validator).unwrap();
    assert_eq!(
        delegations.get(&validator).unwrap().as_u256(),
        U256::from(3_000u64)
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalize_block_undelegate_corrupt_stake_underflow_is_hard_error() {
    let path = temp_db_path("finalize-dpos-undelegate-corrupt-stake");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let validator = [0x5C; 20];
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
    let signing_key = SigningKey::from_slice(&[34u8; 32]).unwrap();
    let mut pbft_block = signed_pbft_block(&signing_key, 1, 159);
    let gas_price = U256::from(1u64);
    let transfer_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xF3,
        sender: validator,
        receiver: Some([0xAA; 20]),
        nonce: 0,
        value: U256::from(10u64),
        gas_price,
        gas_limit: intrinsic_gas(&[], false).unwrap(),
        data: vec![],
        rlp: vec![0xc1, 0xf3],
    });
    write_period_data(
        &storage,
        1,
        &pbft_block,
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
    let (_header_rlp, receipts) = final_chain
        .finalize_block(pbft_block, vec![transfer_tx], vec![])
        .unwrap();
    assert_eq!(receipts.len(), 1);
    assert_eq!(
        receipt_fields(&receipts[0]),
        (
            1,
            intrinsic_gas(&[], false).unwrap(),
            intrinsic_gas(&[], false).unwrap()
        )
    );
    let mut snapshot = final_chain.dpos_snapshot(1.into()).unwrap();
    snapshot
        .total_stakes
        .insert(validator, stored_amount(U256::from(1_000u64)));
    final_chain
        .insert_dpos_snapshot(1.into(), snapshot)
        .unwrap();
    let pre_fail_validator_account = final_chain.account(validator).unwrap().unwrap();
    let pre_fail_validator_balance = *pre_fail_validator_account.balance.as_u256();
    let pre_fail_contract_balance = balance_of(&final_chain, DPOS_CONTRACT_ADDRESS);
    let pre_fail_total_stake = u256_from_big_endian(
        &final_chain
            .dpos_snapshot(1.into())
            .unwrap()
            .total_stakes
            .get(&validator)
            .expect("missing validator stake")
            .to_snapshot_bytes(),
    );

    pbft_block = signed_pbft_block(&signing_key, 2, 160);
    let undelegate_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xF3,
        sender: validator,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 1,
        value: U256::zero(),
        gas_price,
        gas_limit: 100_000,
        data: undelegate_input(validator, U256::from(1_500u64)),
        rlp: vec![0xc1, 0xf3],
    });
    write_period_data(
        &storage,
        2,
        &pbft_block,
        std::slice::from_ref(&undelegate_tx.rlp),
    );

    let err = final_chain
        .finalize_block(pbft_block, vec![undelegate_tx], vec![])
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("DPoS stake underflows on undelegate")
    );
    let post_fail_validator_account = final_chain.account(validator).unwrap().unwrap();
    assert_eq!(
        pre_fail_validator_balance,
        *post_fail_validator_account.balance.as_u256()
    );
    let post_fail_contract_balance = balance_of(&final_chain, DPOS_CONTRACT_ADDRESS);
    assert_eq!(pre_fail_contract_balance, post_fail_contract_balance);
    assert_eq!(
        pre_fail_total_stake,
        u256_from_big_endian(
            &final_chain
                .dpos_snapshot(1.into())
                .unwrap()
                .total_stakes
                .get(&validator)
                .expect("missing validator stake after hard failure")
                .to_snapshot_bytes(),
        )
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}
