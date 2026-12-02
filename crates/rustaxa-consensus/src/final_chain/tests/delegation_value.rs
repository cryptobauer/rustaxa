use super::*;

#[test]
fn native_total_delegation_reads_preserve_live_gas_value_and_nonce_rules() {
    let delegator = [0x61; 20];
    let second_validator = [0x62; 20];
    let initial_balance = U256::from(5_000_000u64);
    let dpos_config = GenesisDposConfig {
        eligibility_balance_threshold: DposTokenAmount::from(U256::from(1_000u64)),
        vote_eligibility_balance_step: DposTokenAmount::from(U256::from(1_000u64)),
        validator_maximum_stake: DposTokenAmount::from(U256::from(30_000u64)),
        minimum_deposit: DposTokenAmount::from(U256::from(1_000u64)),
        ..Default::default()
    };
    let read = get_total_delegation_input(delegator);
    let read_intrinsic = intrinsic_gas(&read, false).unwrap();
    let malformed = DPOS_GET_TOTAL_DELEGATION_SELECTOR.to_vec();

    let pre_path = temp_db_path("native-total-delegation-pre-cornus");
    let pre_storage = Arc::new(Storage::new(Config::new(pre_path.clone())).unwrap());
    let pre_chain = FinalChain::new_with_rewards_config(
        pre_storage.clone(),
        2_000_000.into(),
        0,
        vec![genesis_account(delegator, initial_balance)],
        vec![
            genesis_validator(delegator, U256::from(10_000u64)),
            genesis_validator(second_validator, U256::from(10_000u64)),
        ],
        dpos_config.clone(),
        FinalChainRewardsConfig {
            cornus_period: 2.into(),
            magnolia_period: u64::MAX.into(),
            dpos_delegation_locking_period: 0,
            ..Default::default()
        },
    )
    .unwrap();
    let pre_transactions = vec![
        test_transaction(TestTransactionInput {
            hash_byte: 0xd0,
            sender: delegator,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 0,
            value: U256::from(7u64),
            gas_price: U256::one(),
            gas_limit: 200_000,
            data: read.clone(),
            rlp: vec![0xd0],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0xd1,
            sender: delegator,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 1,
            value: U256::from(9u64),
            gas_price: U256::one(),
            gas_limit: 200_000,
            data: malformed.clone(),
            rlp: vec![0xd1],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0xd2,
            sender: delegator,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 2,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: read_intrinsic + DPOS_BATCH_GET_REWARDS_GAS - 1,
            data: read.clone(),
            rlp: vec![0xd2],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0xd3,
            sender: delegator,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 3,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: read_intrinsic - 1,
            data: read.clone(),
            rlp: vec![0xd3],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0xd4,
            sender: delegator,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 3,
            value: U256::from(1_000u64),
            gas_price: U256::one(),
            gas_limit: 200_000,
            data: delegate_input(second_validator),
            rlp: vec![0xd4],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0xd5,
            sender: delegator,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 4,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: 200_000,
            data: read.clone(),
            rlp: vec![0xd5],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0xd6,
            sender: delegator,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 5,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: 200_000,
            data: undelegate_input(second_validator, U256::from(1_000u64)),
            rlp: vec![0xd6],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0xd7,
            sender: delegator,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 6,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: 200_000,
            data: read.clone(),
            rlp: vec![0xd7],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0xd8,
            sender: delegator,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 7,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: 200_000,
            data: cancel_undelegate_input(second_validator),
            rlp: vec![0xd8],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0xd9,
            sender: delegator,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 8,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: 200_000,
            data: read.clone(),
            rlp: vec![0xd9],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0xda,
            sender: delegator,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 9,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: 200_000,
            data: redelegate_input(second_validator, delegator, U256::from(1_000u64)),
            rlp: vec![0xda],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0xdb,
            sender: delegator,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 10,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: 200_000,
            data: read.clone(),
            rlp: vec![0xdb],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0xdc,
            sender: delegator,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 11,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: 200_000,
            data: undelegate_input(delegator, U256::from(11_000u64)),
            rlp: vec![0xdc],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0xdd,
            sender: delegator,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 12,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: 200_000,
            data: read.clone(),
            rlp: vec![0xdd],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0xde,
            sender: delegator,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 13,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: 200_000,
            data: confirm_undelegate_input(delegator),
            rlp: vec![0xde],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0xdf,
            sender: delegator,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 14,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: 200_000,
            data: read.clone(),
            rlp: vec![0xdf],
        }),
    ];
    let pre_execution = pre_chain
        .execute_native_transactions(1.into(), &pre_transactions)
        .unwrap();
    assert_eq!(
        pre_execution
            .receipts
            .iter()
            .map(|receipt| receipt.status_code)
            .collect::<Vec<_>>(),
        vec![1, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1]
    );
    for (index, count) in [(0, 1u64), (5, 2), (7, 1), (9, 2), (11, 1), (13, 0), (15, 0)] {
        assert_eq!(
            pre_execution.receipts[index].gas_used.as_u64(),
            read_intrinsic + count * DPOS_BATCH_GET_REWARDS_GAS,
            "read at transaction {index} must price live membership"
        );
        assert!(pre_execution.receipts[index].logs.is_empty());
    }
    assert_eq!(
        pre_execution.receipts[1].gas_used.as_u64(),
        intrinsic_gas(&malformed, false).unwrap()
    );
    assert_eq!(pre_execution.receipts[2].gas_used.as_u64(), read_intrinsic);
    assert_eq!(
        pre_execution.receipts[3].gas_used.as_u64(),
        read_intrinsic - 1
    );
    assert_eq!(pre_execution.accounts.get(&delegator).unwrap().nonce, 15);
    assert_eq!(
        (*pre_execution
            .accounts
            .get(&DPOS_CONTRACT_ADDRESS)
            .unwrap()
            .balance
            .as_u256()),
        U256::from(10_007u64),
        "only the successful pre-Cornus read value remains after final principal release"
    );
    assert!(
        !pre_execution
            .dpos_snapshot
            .total_stakes
            .contains_key(&delegator)
    );
    assert_eq!(
        pre_execution
            .accounts
            .get(&DPOS_CONTRACT_ADDRESS)
            .unwrap()
            .nonce,
        1
    );
    let restarted =
        decode_dpos_snapshot_rlp(&encode_dpos_snapshot_rlp(&pre_execution.dpos_snapshot).unwrap())
            .unwrap();
    let restarted_read = pre_chain
        .apply_dpos_total_delegation_read(&restarted, Ok(delegator))
        .unwrap();
    assert_eq!(restarted_read.status_code, 1);
    assert_eq!(
        u256_from_big_endian(&restarted_read.code_retval),
        U256::zero()
    );

    let cornus_path = temp_db_path("native-total-delegation-cornus");
    let cornus_storage = Arc::new(Storage::new(Config::new(cornus_path.clone())).unwrap());
    let cornus_chain = FinalChain::new_with_rewards_config(
        cornus_storage.clone(),
        1_000_000.into(),
        0,
        vec![genesis_account(delegator, initial_balance)],
        vec![genesis_validator(delegator, U256::from(10_000u64))],
        dpos_config,
        FinalChainRewardsConfig {
            cornus_period: 1.into(),
            ..Default::default()
        },
    )
    .unwrap();
    let mut permissive_read = read.clone();
    permissive_read[4..16].fill(0xee);
    permissive_read.extend_from_slice(&[0xaa]);
    let cornus_transactions = vec![
        test_transaction(TestTransactionInput {
            hash_byte: 0xe0,
            sender: delegator,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 0,
            value: U256::one(),
            gas_price: U256::one(),
            gas_limit: 200_000,
            data: read.clone(),
            rlp: vec![0xe0],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0xe1,
            sender: delegator,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 1,
            value: U256::one(),
            gas_price: U256::one(),
            gas_limit: 200_000,
            data: malformed.clone(),
            rlp: vec![0xe1],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0xe2,
            sender: delegator,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 2,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: read_intrinsic - 1,
            data: read.clone(),
            rlp: vec![0xe2],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0xe3,
            sender: delegator,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 3,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: read_intrinsic + DPOS_BATCH_GET_REWARDS_GAS - 1,
            data: read.clone(),
            rlp: vec![0xe3],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0xe4,
            sender: delegator,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 4,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: 200_000,
            data: permissive_read,
            rlp: vec![0xe4],
        }),
    ];
    let cornus_execution = cornus_chain
        .execute_native_transactions(1.into(), &cornus_transactions)
        .unwrap();
    assert_eq!(
        cornus_execution
            .receipts
            .iter()
            .map(|receipt| receipt.status_code)
            .collect::<Vec<_>>(),
        vec![0, 0, 0, 0, 1]
    );
    assert_eq!(
        cornus_execution.receipts[0].gas_used.as_u64(),
        read_intrinsic
    );
    assert_eq!(
        cornus_execution.receipts[1].gas_used.as_u64(),
        intrinsic_gas(&malformed, false).unwrap(),
        "Cornus value rejection must precede malformed-address handling"
    );
    assert_eq!(
        cornus_execution.receipts[2].gas_used.as_u64(),
        read_intrinsic - 1
    );
    assert_eq!(
        cornus_execution.receipts[3].gas_used.as_u64(),
        read_intrinsic
    );
    assert_eq!(cornus_execution.accounts.get(&delegator).unwrap().nonce, 5);
    assert_eq!(
        (*cornus_execution
            .accounts
            .get(&DPOS_CONTRACT_ADDRESS)
            .unwrap()
            .balance
            .as_u256()),
        U256::from(10_000u64)
    );
    let mut malformed_nonpayable = dpos_call_request(1, malformed);
    malformed_nonpayable.value = U256::one().into();
    let malformed_nonpayable = cornus_chain.call(malformed_nonpayable).unwrap();
    assert_eq!(malformed_nonpayable.gas_used.as_u64(), 0);
    assert_eq!(malformed_nonpayable.code_err, "DPoS method is not payable");

    drop(pre_chain);
    drop(pre_storage);
    drop(cornus_chain);
    drop(cornus_storage);
    let _ = std::fs::remove_dir_all(pre_path);
    let _ = std::fs::remove_dir_all(cornus_path);
}

#[test]
fn apply_dpos_mutation_transaction_delegates_injected_transaction_value() {
    let path = temp_db_path("apply-dpos-mutation-delegate");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let final_chain = new_final_chain_with_dpos(
        storage.clone(),
        vec![],
        U256::from(1_000u64),
        U256::from(1_000u64),
        U256::from(30_000u64),
    );
    let validator = [0x22; 20];
    let delegator = [0xD1; 20];
    let tx_value = U256::from(1_500u64);
    let mut delegate_tx = DposTransaction::Delegate {
        delegator,
        validator,
        amount: vec![],
    };
    let mut dpos_snapshot = sample_dpos_snapshot_with_undelegations();
    let mut accounts = HashMap::new();
    let request_value = rustaxa_types::FinalChainTransactionValue::from(tx_value);
    FinalChain::inject_dpos_transaction_value(&mut delegate_tx, request_value);
    let previous_stake = u256_from_big_endian(
        &dpos_snapshot
            .total_stakes
            .get(&validator)
            .expect("validator exists in baseline snapshot")
            .to_snapshot_bytes(),
    );

    let outcome = final_chain
        .apply_dpos_mutation_transaction(1.into(), delegate_tx, &mut dpos_snapshot, &mut accounts)
        .unwrap();

    assert_eq!(outcome.status_code, 1);
    assert_eq!(
        u256_from_big_endian(
            &dpos_snapshot
                .total_stakes
                .get(&validator)
                .expect("validator should still exist")
                .to_snapshot_bytes(),
        ),
        previous_stake + tx_value
    );
    assert_eq!(
        u256_from_big_endian(
            &dpos_snapshot
                .delegations
                .get(&validator)
                .expect("validator delegations should exist")
                .get(&delegator)
                .expect("delegate amount should be recorded")
                .to_snapshot_bytes(),
        ),
        tx_value
    );
    assert_eq!(request_value.as_u256(), tx_value);

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn apply_dpos_mutation_transaction_delegate_failures_do_not_modify_state() {
    let path = temp_db_path("apply-dpos-mutation-failure-rollback");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let final_chain = new_final_chain_with_dpos(
        storage.clone(),
        vec![],
        U256::from(1_000u64),
        U256::from(1_000u64),
        U256::from(30_000u64),
    );
    let mut dpos_snapshot = sample_dpos_snapshot_with_undelegations();
    let mut accounts = HashMap::new();
    let before_snapshot = dpos_snapshot.clone();
    let dpos_tx = DposTransaction::Delegate {
        delegator: [0xD2; 20],
        validator: [0xFF; 20],
        amount: u256_to_big_endian(U256::from(1_000u64)),
    };

    let outcome = final_chain
        .apply_dpos_mutation_transaction(1.into(), dpos_tx, &mut dpos_snapshot, &mut accounts)
        .unwrap();

    assert_eq!(outcome.status_code, 0);
    assert_eq!(dpos_snapshot, before_snapshot);
    assert!(accounts.is_empty());

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}
