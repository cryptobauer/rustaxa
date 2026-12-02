use super::*;

#[test]
fn native_validator_page_reads_preserve_live_gas_value_and_failure_rules() {
    let validators = (1u8..=3)
        .map(|index| {
            genesis_validator_with_metadata(
                [index; 20],
                U256::from(10_000u64),
                [index; 20],
                0,
                &format!("validator {index}"),
                &format!("endpoint {index}"),
            )
        })
        .collect::<Vec<_>>();
    let dpos_config = GenesisDposConfig {
        eligibility_balance_threshold: DposTokenAmount::from(U256::from(1_000u64)),
        vote_eligibility_balance_step: DposTokenAmount::from(U256::from(1_000u64)),
        validator_maximum_stake: DposTokenAmount::from(U256::from(30_000u64)),
        minimum_deposit: DposTokenAmount::from(U256::from(1_000u64)),
        ..Default::default()
    };
    let reader = [0x71; 20];
    let initial_reader_balance = U256::from(2_000_000u64);

    let pre_path = temp_db_path("native-validator-pages-pre-cornus");
    let pre_storage = Arc::new(Storage::new(Config::new(pre_path.clone())).unwrap());
    let pre_chain = FinalChain::new_with_rewards_config(
        pre_storage.clone(),
        1_000_000.into(),
        0,
        vec![
            genesis_account(reader, initial_reader_balance),
            genesis_account([2; 20], U256::from(1_000_000u64)),
        ],
        validators.clone(),
        dpos_config.clone(),
        FinalChainRewardsConfig {
            cornus_period: 2.into(),
            magnolia_period: 2.into(),
            dpos_delegation_locking_period: 0,
            ..Default::default()
        },
    )
    .unwrap();
    let undelegate = undelegate_input([2; 20], U256::from(10_000u64));
    let page = get_validators_input(0);
    let owner_page = get_validators_for_input([1; 20], 0);
    let malformed = DPOS_GET_VALIDATORS_SELECTOR.to_vec();
    let page_intrinsic = intrinsic_gas(&page, false).unwrap();
    let pre_transactions = vec![
        test_transaction(TestTransactionInput {
            hash_byte: 0x91,
            sender: [2; 20],
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 0,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: 200_000,
            data: undelegate,
            rlp: vec![0xc1, 0x91],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0x92,
            sender: reader,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 0,
            value: U256::from(7u64),
            gas_price: U256::one(),
            gas_limit: 200_000,
            data: page.clone(),
            rlp: vec![0xc1, 0x92],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0x93,
            sender: reader,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 1,
            value: U256::from(9u64),
            gas_price: U256::one(),
            gas_limit: 200_000,
            data: owner_page.clone(),
            rlp: vec![0xc1, 0x93],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0x94,
            sender: reader,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 2,
            value: U256::from(11u64),
            gas_price: U256::one(),
            gas_limit: 200_000,
            data: malformed.clone(),
            rlp: vec![0xc1, 0x94],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0x95,
            sender: reader,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 3,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: page_intrinsic - 1,
            data: page.clone(),
            rlp: vec![0xc1, 0x95],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0x96,
            sender: reader,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 3,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: page_intrinsic,
            data: page.clone(),
            rlp: vec![0xc1, 0x96],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0x97,
            sender: reader,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 4,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: 200_000,
            data: page.clone(),
            rlp: vec![0xc1, 0x97],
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
        vec![1, 1, 1, 0, 0, 0, 1]
    );
    assert_eq!(
        pre_execution.receipts[1].gas_used.as_u64(),
        page_intrinsic + 2 * DPOS_BATCH_GET_REWARDS_GAS,
        "the read must price the post-deletion live validator count"
    );
    assert_eq!(
        pre_execution.receipts[2].gas_used.as_u64(),
        intrinsic_gas(&owner_page, false).unwrap()
            + DPOS_GET_VALIDATORS_MAX_COUNT as u64 * DPOS_BATCH_GET_REWARDS_GAS
    );
    assert_eq!(
        pre_execution.receipts[3].gas_used.as_u64(),
        intrinsic_gas(&malformed, false).unwrap()
    );
    assert_eq!(
        pre_execution.receipts[4].gas_used.as_u64(),
        page_intrinsic - 1
    );
    assert_eq!(pre_execution.receipts[5].gas_used.as_u64(), page_intrinsic);
    assert_eq!(pre_execution.accounts.get(&reader).unwrap().nonce, 5);
    assert_eq!(
        (*pre_execution
            .accounts
            .get(&DPOS_CONTRACT_ADDRESS)
            .unwrap()
            .balance
            .as_u256()),
        U256::from(30_016u64)
    );
    assert_eq!(
        pre_execution
            .accounts
            .get(&DPOS_CONTRACT_ADDRESS)
            .unwrap()
            .nonce,
        1
    );
    assert!(
        pre_execution.receipts[1..]
            .iter()
            .all(|receipt| receipt.logs.is_empty())
    );
    assert_eq!(
        pre_execution.dpos_snapshot.validator_order,
        vec![[1; 20], [3; 20]]
    );
    let live_page = pre_chain
        .apply_dpos_validator_page_read(
            &pre_execution.dpos_snapshot,
            1.into(),
            DposTransaction::GetValidators(Ok(0)),
        )
        .unwrap();
    assert_eq!(live_page.status_code, 1);
    assert_eq!(
        validator_page_addresses(&live_page.code_retval),
        (vec![[1; 20], [3; 20]], true)
    );
    let restarted_snapshot =
        decode_dpos_snapshot_rlp(&encode_dpos_snapshot_rlp(&pre_execution.dpos_snapshot).unwrap())
            .unwrap();
    let restarted_page = pre_chain
        .apply_dpos_validator_page_read(
            &restarted_snapshot,
            1.into(),
            DposTransaction::GetValidators(Ok(0)),
        )
        .unwrap();
    assert_eq!(restarted_page, live_page);

    let cornus_path = temp_db_path("native-validator-pages-cornus");
    let cornus_storage = Arc::new(Storage::new(Config::new(cornus_path.clone())).unwrap());
    let cornus_chain = FinalChain::new_with_rewards_config(
        cornus_storage.clone(),
        1_000_000.into(),
        0,
        vec![genesis_account(reader, initial_reader_balance)],
        validators,
        dpos_config,
        FinalChainRewardsConfig {
            cornus_period: 1.into(),
            ..Default::default()
        },
    )
    .unwrap();
    let overflow = get_validators_input(0xcccc_cccd);
    let malformed_for = DPOS_GET_VALIDATORS_FOR_SELECTOR.to_vec();
    let cornus_transactions = vec![
        test_transaction(TestTransactionInput {
            hash_byte: 0xa1,
            sender: reader,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 0,
            value: U256::one(),
            gas_price: U256::one(),
            gas_limit: 200_000,
            data: page.clone(),
            rlp: vec![0xc1, 0xa1],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0xa2,
            sender: reader,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 1,
            value: U256::one(),
            gas_price: U256::one(),
            gas_limit: 200_000,
            data: malformed_for,
            rlp: vec![0xc1, 0xa2],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0xa3,
            sender: reader,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 2,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: 200_000,
            data: malformed.clone(),
            rlp: vec![0xc1, 0xa3],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0xa4,
            sender: reader,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 3,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: 200_000,
            data: overflow.clone(),
            rlp: vec![0xc1, 0xa4],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0xa5,
            sender: reader,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 4,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: page_intrinsic - 1,
            data: page.clone(),
            rlp: vec![0xc1, 0xa5],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0xa6,
            sender: reader,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 5,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: page_intrinsic,
            data: page.clone(),
            rlp: vec![0xc1, 0xa6],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0xa7,
            sender: reader,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 6,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: 200_000,
            data: page.clone(),
            rlp: vec![0xc1, 0xa7],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0xa8,
            sender: reader,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 7,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: 200_000,
            data: owner_page.clone(),
            rlp: vec![0xc1, 0xa8],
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
        vec![0, 0, 0, 1, 0, 0, 1, 1]
    );
    assert_eq!(
        cornus_execution.receipts[0].gas_used.as_u64(),
        page_intrinsic
    );
    assert_eq!(
        cornus_execution.receipts[1].gas_used.as_u64(),
        intrinsic_gas(&DPOS_GET_VALIDATORS_FOR_SELECTOR, false).unwrap()
    );
    assert_eq!(
        cornus_execution.receipts[2].gas_used.as_u64(),
        intrinsic_gas(&malformed, false).unwrap()
    );
    assert_eq!(
        cornus_execution.receipts[3].gas_used.as_u64(),
        intrinsic_gas(&overflow, false).unwrap() + DPOS_BATCH_GET_REWARDS_GAS
    );
    assert_eq!(
        cornus_execution.receipts[4].gas_used.as_u64(),
        page_intrinsic - 1
    );
    assert_eq!(
        cornus_execution.receipts[5].gas_used.as_u64(),
        page_intrinsic
    );
    assert_eq!(cornus_execution.accounts.get(&reader).unwrap().nonce, 8);
    assert!(
        cornus_execution
            .receipts
            .iter()
            .all(|receipt| receipt.logs.is_empty())
    );
    assert_eq!(
        (*cornus_execution
            .accounts
            .get(&DPOS_CONTRACT_ADDRESS)
            .unwrap()
            .balance
            .as_u256()),
        U256::from(30_000u64)
    );

    drop(pre_chain);
    drop(pre_storage);
    drop(cornus_chain);
    drop(cornus_storage);
    let _ = std::fs::remove_dir_all(pre_path);
    let _ = std::fs::remove_dir_all(cornus_path);
}

#[test]
fn call_reads_genesis_dpos_validator_metadata() {
    let path = temp_db_path("call-genesis-dpos-metadata");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let validator = [0x10; 20];
    let owner = [0xA1; 20];
    let description = "metadata-backed validator";
    let endpoint = "https://validator.example";
    let final_chain = new_final_chain_with_dpos(
        storage.clone(),
        vec![genesis_validator_with_metadata(
            validator,
            U256::from(10_000u64),
            owner,
            12,
            description,
            endpoint,
        )],
        U256::from(1_000u64),
        U256::from(1_000u64),
        U256::from(30_000u64),
    );

    let validator_info = final_chain
        .call(dpos_call_request(0, get_validator_input(validator)))
        .unwrap();

    let description_offset = 8 * 32;
    let endpoint_offset =
        description_offset + abi_dynamic_bytes_tail_len(description.as_bytes()).unwrap();
    let expected_len = 32
        + description_offset
        + abi_dynamic_bytes_tail_len(description.as_bytes()).unwrap()
        + abi_dynamic_bytes_tail_len(endpoint.as_bytes()).unwrap();
    assert_eq!(validator_info.code_err, "");
    assert_eq!(validator_info.code_retval.len(), expected_len);
    assert_eq!(
        u256_from_big_endian(&validator_info.code_retval[96..128]),
        U256::from(12u64)
    );
    assert_eq!(
        &validator_info.code_retval[192..224],
        &abi_word_from_address(owner)
    );
    assert_eq!(
        u256_from_big_endian(&validator_info.code_retval[224..256]),
        U256::from(description_offset as u64)
    );
    assert_eq!(
        u256_from_big_endian(&validator_info.code_retval[256..288]),
        U256::from(endpoint_offset as u64)
    );
    assert_abi_string_tail(
        &validator_info.code_retval,
        32,
        description_offset,
        description,
    );
    assert_abi_string_tail(&validator_info.code_retval, 32, endpoint_offset, endpoint);

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}
