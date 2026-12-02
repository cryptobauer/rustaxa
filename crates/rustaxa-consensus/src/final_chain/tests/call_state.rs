use super::*;

#[test]
fn native_fixed_singleton_reads_preserve_gas_rollback_and_live_state() {
    let sender = [0x61; 20];
    let validator = [0x62; 20];
    let initial_balance = U256::from(2_000_000u64);
    let initial_stake = U256::from(10_000u64);
    let dpos_config = GenesisDposConfig {
        eligibility_balance_threshold: DposTokenAmount::from(U256::from(1_000u64)),
        vote_eligibility_balance_step: DposTokenAmount::from(U256::from(1_000u64)),
        validator_maximum_stake: DposTokenAmount::from(U256::from(30_000u64)),
        ..Default::default()
    };

    let pre_path = temp_db_path("native-fixed-singleton-pre-cornus");
    let pre_storage = Arc::new(Storage::new(Config::new(pre_path.clone())).unwrap());
    let pre_chain = FinalChain::new_with_rewards_config(
        pre_storage.clone(),
        1_000_000.into(),
        0,
        vec![genesis_account(sender, initial_balance)],
        vec![genesis_validator(validator, initial_stake)],
        dpos_config.clone(),
        FinalChainRewardsConfig {
            cornus_period: 2.into(),
            ..Default::default()
        },
    )
    .unwrap();
    let validator_input = get_validator_input(validator);
    let validator_intrinsic = intrinsic_gas(&validator_input, false).unwrap();
    let pre_transactions = vec![
        test_transaction(TestTransactionInput {
            hash_byte: 0x71,
            sender,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 0,
            value: U256::from(7u64),
            gas_price: U256::one(),
            gas_limit: 100_000,
            data: validator_input.clone(),
            rlp: vec![0xc1, 0x71],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0x72,
            sender,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 1,
            value: U256::from(9u64),
            gas_price: U256::one(),
            gas_limit: 100_000,
            data: DPOS_GET_VALIDATOR_SELECTOR.to_vec(),
            rlp: vec![0xc1, 0x72],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0x73,
            sender,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 2,
            value: U256::from(11u64),
            gas_price: U256::one(),
            gas_limit: 100_000,
            data: get_undelegation_v2_input(sender, validator, 1),
            rlp: vec![0xc1, 0x73],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0x74,
            sender,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 3,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: validator_intrinsic,
            data: validator_input.clone(),
            rlp: vec![0xc1, 0x74],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0x75,
            sender,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 4,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: 100_000,
            data: validator_input.clone(),
            rlp: vec![0xc1, 0x75],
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
        vec![1, 0, 0, 0, 1]
    );
    assert_eq!(
        pre_execution.receipts[0].gas_used.as_u64(),
        validator_intrinsic + DPOS_GET_METHOD_GAS
    );
    assert_eq!(
        pre_execution.receipts[1].gas_used.as_u64(),
        intrinsic_gas(&DPOS_GET_VALIDATOR_SELECTOR, false).unwrap() + DPOS_GET_METHOD_GAS
    );
    assert_eq!(
        pre_execution.receipts[2].gas_used.as_u64(),
        intrinsic_gas(&get_undelegation_v2_input(sender, validator, 1), false,).unwrap()
    );
    assert_eq!(
        pre_execution.receipts[3].gas_used.as_u64(),
        validator_intrinsic
    );
    assert!(
        pre_execution
            .receipts
            .iter()
            .all(|receipt| receipt.logs.is_empty())
    );
    assert_eq!(pre_execution.accounts.get(&sender).unwrap().nonce, 5);
    assert_eq!(
        (*pre_execution
            .accounts
            .get(&DPOS_CONTRACT_ADDRESS)
            .unwrap()
            .balance
            .as_u256()),
        initial_stake + U256::from(7u64)
    );
    assert_eq!(
        pre_execution
            .accounts
            .get(&DPOS_CONTRACT_ADDRESS)
            .unwrap()
            .nonce,
        1
    );

    let cornus_path = temp_db_path("native-fixed-singleton-cornus");
    let cornus_storage = Arc::new(Storage::new(Config::new(cornus_path.clone())).unwrap());
    let cornus_chain = FinalChain::new_with_rewards_config(
        cornus_storage.clone(),
        1_000_000.into(),
        0,
        vec![genesis_account(validator, initial_balance)],
        vec![genesis_validator(validator, initial_stake)],
        dpos_config,
        FinalChainRewardsConfig {
            cornus_period: 1.into(),
            cornus_delegation_locking_period: 0,
            cacti_period: u64::MAX.into(),
            ..Default::default()
        },
    )
    .unwrap();
    let undelegate = undelegate_v2_input(validator, U256::from(1_000u64));
    let get_v2 = get_undelegation_v2_input(validator, validator, 1);
    let malformed_v2 = DPOS_GET_UNDELEGATION_V2_SELECTOR.to_vec();
    let missing_v2 = get_undelegation_v2_input(validator, validator, 99);
    let cornus_transactions = vec![
        test_transaction(TestTransactionInput {
            hash_byte: 0x81,
            sender: validator,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 0,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: 100_000,
            data: undelegate,
            rlp: vec![0xc1, 0x81],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0x82,
            sender: validator,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 1,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: 100_000,
            data: validator_input.clone(),
            rlp: vec![0xc1, 0x82],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0x83,
            sender: validator,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 2,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: 100_000,
            data: get_v2.clone(),
            rlp: vec![0xc1, 0x83],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0x84,
            sender: validator,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 3,
            value: U256::one(),
            gas_price: U256::one(),
            gas_limit: 100_000,
            data: validator_input.clone(),
            rlp: vec![0xc1, 0x84],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0x85,
            sender: validator,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 4,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: 100_000,
            data: malformed_v2.clone(),
            rlp: vec![0xc1, 0x85],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0x86,
            sender: validator,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 5,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: 100_000,
            data: missing_v2.clone(),
            rlp: vec![0xc1, 0x86],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0x87,
            sender: validator,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 6,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: validator_intrinsic,
            data: validator_input.clone(),
            rlp: vec![0xc1, 0x87],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0x88,
            sender: validator,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 7,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: 100_000,
            data: validator_input,
            rlp: vec![0xc1, 0x88],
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
        vec![1, 1, 1, 0, 0, 0, 0, 1]
    );
    assert_eq!(
        cornus_execution.receipts[3].gas_used.as_u64(),
        validator_intrinsic
    );
    assert_eq!(
        cornus_execution.receipts[4].gas_used.as_u64(),
        intrinsic_gas(&malformed_v2, false).unwrap() + DPOS_GET_METHOD_GAS
    );
    assert_eq!(
        cornus_execution.receipts[5].gas_used.as_u64(),
        intrinsic_gas(&missing_v2, false).unwrap() + DPOS_GET_METHOD_GAS
    );
    assert_eq!(
        cornus_execution.receipts[6].gas_used.as_u64(),
        validator_intrinsic
    );
    assert_eq!(cornus_execution.accounts.get(&validator).unwrap().nonce, 8);
    assert!(
        cornus_execution.receipts[1..]
            .iter()
            .all(|receipt| receipt.logs.is_empty())
    );

    let validator_read = cornus_chain
        .apply_dpos_fixed_singleton_read(
            &cornus_execution.dpos_snapshot,
            1.into(),
            DposTransaction::GetValidator(Ok(validator)),
        )
        .unwrap();
    assert_eq!(validator_read.status_code, 1);
    assert_eq!(
        u256_from_big_endian(&validator_read.code_retval[32..64]),
        U256::from(9_000u64)
    );
    let undelegation_read = cornus_chain
        .apply_dpos_fixed_singleton_read(
            &cornus_execution.dpos_snapshot,
            1.into(),
            DposTransaction::GetUndelegationV2(Ok(DposUndelegationV2Read {
                delegator: validator,
                validator,
                id: 1,
            })),
        )
        .unwrap();
    assert_eq!(undelegation_read.status_code, 1);
    assert_eq!(
        u256_from_big_endian(&undelegation_read.code_retval[0..32]),
        U256::from(1_000u64)
    );
    assert_eq!(
        u256_from_big_endian(&undelegation_read.code_retval[128..160]),
        U256::one()
    );
    let restarted_snapshot = decode_dpos_snapshot_rlp(
        &encode_dpos_snapshot_rlp(&cornus_execution.dpos_snapshot).unwrap(),
    )
    .unwrap();
    let restarted_read = cornus_chain
        .apply_dpos_fixed_singleton_read(
            &restarted_snapshot,
            1.into(),
            DposTransaction::GetUndelegationV2(Ok(DposUndelegationV2Read {
                delegator: validator,
                validator,
                id: 1,
            })),
        )
        .unwrap();
    assert_eq!(restarted_read, undelegation_read);

    drop(pre_chain);
    drop(pre_storage);
    drop(cornus_chain);
    drop(cornus_storage);
    let _ = std::fs::remove_dir_all(pre_path);
    let _ = std::fs::remove_dir_all(cornus_path);
}

#[test]
fn call_executes_dpos_mutations_without_persisting_transient_state() {
    let path = temp_db_path("call-estimates-dpos-mutations");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let validator = [0x10; 20];
    let new_validator = [0x22; 20];
    let mut final_chain = new_final_chain_with_dpos(
        storage.clone(),
        vec![genesis_validator(validator, U256::from(10_000u64))],
        U256::from(1_000u64),
        U256::from(1_000u64),
        U256::from(30_000u64),
    );
    final_chain.rewards_config.fix_claim_all_block_num = u64::MAX.into();

    let register = final_chain
        .call(dpos_call_request(
            0,
            register_validator_input(new_validator, &[0x77; 65], [0x88; 32], 10, "test", "test"),
        ))
        .unwrap();
    assert_eq!(register.consensus_err, "");
    assert_eq!(register.code_retval, Vec::<u8>::new());
    assert_eq!(register.code_err, "calculated Rx is larger than curve P");
    assert!(register.logs.is_empty());
    assert_eq!(
        register.gas_used.as_u64(),
        intrinsic_gas(
            &register_validator_input(new_validator, &[0x77; 65], [0x88; 32], 10, "test", "test",),
            false
        )
        .unwrap()
            + DPOS_REGISTER_VALIDATOR_GAS
    );

    let delegate_input = delegate_input(validator);
    let mut delegate_request = dpos_call_request(0, delegate_input.clone());
    delegate_request.value = U256::from(1_000u64).into();
    let delegate = final_chain.call(delegate_request).unwrap();
    assert_eq!(delegate.code_err, "");
    assert_eq!(delegate.consensus_err, "");
    assert_eq!(delegate.code_retval, Vec::<u8>::new());
    assert_eq!(delegate.logs.len(), 1);
    assert_eq!(delegate.logs[0].address, DPOS_CONTRACT_ADDRESS);
    assert_eq!(
        delegate.gas_used.as_u64(),
        intrinsic_gas(&delegate_input, false).unwrap() + DPOS_DELEGATE_GAS
    );

    let mut undelegate_v2 =
        dpos_call_request(0, undelegate_v2_input(validator, U256::from(1_000u64)));
    undelegate_v2.sender = validator;
    let undelegate_v2 = final_chain.call(undelegate_v2).unwrap();
    assert!(undelegate_v2.code_err.is_empty());
    assert_eq!(undelegate_v2.code_retval, abi_word_from_u64(1).to_vec());
    assert_eq!(undelegate_v2.logs.len(), 1);

    let legacy_claim_all = final_chain
        .call(dpos_call_request(0, claim_all_rewards_batch_input(0)))
        .unwrap();
    assert!(legacy_claim_all.code_err.is_empty());
    assert_eq!(
        legacy_claim_all.code_retval,
        abi_word_from_bool(true).to_vec()
    );
    assert!(legacy_claim_all.logs.is_empty());

    let current_claim_all = final_chain
        .call(dpos_call_request(0, claim_all_rewards_input()))
        .unwrap();
    assert!(current_claim_all.code_err.is_empty());
    assert!(current_claim_all.code_retval.is_empty());

    assert_eq!(
        final_chain
            .dpos_eligible_vote_count(0.into(), new_validator)
            .unwrap(),
        0
    );
    assert_eq!(
        balance_of(&final_chain, DPOS_CONTRACT_ADDRESS),
        U256::from(10_000u64)
    );

    let malformed = final_chain
        .call(dpos_call_request(0, {
            let mut input = DPOS_DELEGATE_SELECTOR.to_vec();
            input.push(0x11);
            input
        }))
        .unwrap();
    assert_eq!(
        malformed.code_err,
        format!(
            "Rust FinalChain::call malformed DPoS mutation 0x{}",
            selector_hex(DPOS_DELEGATE_SELECTOR)
        )
    );
    let malformed_input = {
        let mut input = DPOS_DELEGATE_SELECTOR.to_vec();
        input.push(0x11);
        input
    };
    assert_eq!(
        malformed.gas_used.as_u64(),
        intrinsic_gas(&malformed_input, false).unwrap() + DPOS_DELEGATE_GAS
    );
    assert_eq!(malformed.code_retval, Vec::<u8>::new());
    assert!(malformed.logs.is_empty());

    let mut nonpayable = dpos_call_request(0, claim_rewards_input(validator));
    nonpayable.value = U256::one().into();
    let nonpayable = final_chain.call(nonpayable).unwrap();
    assert_eq!(nonpayable.code_err, "Method is not payable");
    assert_eq!(
        nonpayable.gas_used.as_u64(),
        intrinsic_gas(&claim_rewards_input(validator), false).unwrap()
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}
