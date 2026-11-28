use super::*;

#[test]
fn native_undelegation_pages_preserve_live_lifecycle_fork_value_and_gas_rules() {
    let validator = [0x61; 20];
    let initial_balance = U256::from(5_000_000u64);
    let dpos_config = GenesisDposConfig {
        eligibility_balance_threshold: DposTokenAmount::from(U256::from(1_000u64)),
        vote_eligibility_balance_step: DposTokenAmount::from(U256::from(1_000u64)),
        validator_maximum_stake: DposTokenAmount::from(U256::from(30_000u64)),
        minimum_deposit: DposTokenAmount::from(U256::from(1_000u64)),
        ..Default::default()
    };

    let pre_path = temp_db_path("native-undelegation-pages-pre-cornus");
    let pre_storage = Arc::new(Storage::new(Config::new(pre_path.clone())).unwrap());
    let pre_chain = FinalChain::new_with_rewards_config(
        pre_storage.clone(),
        1_000_000.into(),
        0,
        vec![genesis_account(validator, initial_balance)],
        vec![genesis_validator(validator, U256::from(10_000u64))],
        dpos_config.clone(),
        FinalChainRewardsConfig {
            cornus_period: 2.into(),
            magnolia_period: 2.into(),
            dpos_delegation_locking_period: 0,
            ..Default::default()
        },
    )
    .unwrap();
    let undelegate = undelegate_input(validator, U256::from(1_000u64));
    let v1_page = get_undelegations_input(validator, 0);
    let v2_page = get_undelegations_v2_input(validator, 0);
    let malformed_v1 = DPOS_GET_UNDELEGATIONS_SELECTOR.to_vec();
    let v1_intrinsic = intrinsic_gas(&v1_page, false).unwrap();
    let pre_transactions = vec![
        test_transaction(TestTransactionInput {
            hash_byte: 0xb1,
            sender: validator,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 0,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: 200_000,
            data: undelegate,
            rlp: vec![0xc1, 0xb1],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0xb2,
            sender: validator,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 1,
            value: U256::from(7u64),
            gas_price: U256::one(),
            gas_limit: 200_000,
            data: v1_page.clone(),
            rlp: vec![0xc1, 0xb2],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0xb3,
            sender: validator,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 2,
            value: U256::from(11u64),
            gas_price: U256::one(),
            gas_limit: 200_000,
            data: malformed_v1.clone(),
            rlp: vec![0xc1, 0xb3],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0xb4,
            sender: validator,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 3,
            value: U256::from(13u64),
            gas_price: U256::one(),
            gas_limit: 200_000,
            data: v2_page.clone(),
            rlp: vec![0xc1, 0xb4],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0xb5,
            sender: validator,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 4,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: v1_intrinsic + DPOS_BATCH_GET_REWARDS_GAS - 1,
            data: v1_page.clone(),
            rlp: vec![0xc1, 0xb5],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0xb6,
            sender: validator,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 5,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: v1_intrinsic - 1,
            data: v1_page.clone(),
            rlp: vec![0xc1, 0xb6],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0xb7,
            sender: validator,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 5,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: 200_000,
            data: v1_page.clone(),
            rlp: vec![0xc1, 0xb7],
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
        vec![1, 1, 0, 0, 0, 0, 1]
    );
    assert_eq!(
        pre_execution.receipts[1].gas_used.as_u64(),
        v1_intrinsic + DPOS_BATCH_GET_REWARDS_GAS
    );
    assert_eq!(
        pre_execution.receipts[2].gas_used.as_u64(),
        intrinsic_gas(&malformed_v1, false).unwrap()
    );
    assert_eq!(
        pre_execution.receipts[3].gas_used.as_u64(),
        intrinsic_gas(&v2_page, false).unwrap()
    );
    assert_eq!(pre_execution.receipts[4].gas_used.as_u64(), v1_intrinsic);
    assert_eq!(
        pre_execution.receipts[5].gas_used.as_u64(),
        v1_intrinsic - 1
    );
    assert_eq!(pre_execution.accounts.get(&validator).unwrap().nonce, 6);
    assert_eq!(
        (*pre_execution
            .accounts
            .get(&DPOS_CONTRACT_ADDRESS)
            .unwrap()
            .balance
            .as_u256()),
        U256::from(10_007u64),
        "only the successful pre-Cornus V1 read may add call value to escrow"
    );
    assert!(
        pre_execution.receipts[1..]
            .iter()
            .all(|receipt| receipt.logs.is_empty())
    );
    let pre_read = pre_chain
        .apply_dpos_undelegation_page_read(
            &pre_execution.dpos_snapshot,
            1.into(),
            DposTransaction::GetUndelegations(Ok(DposUndelegationPageRead {
                delegator: validator,
                batch: 0,
            })),
        )
        .unwrap();
    assert_eq!(pre_read.status_code, 1);
    assert_eq!(static_dpos_page_header(&pre_read.code_retval), (1, true));
    assert_eq!(
        u256_from_big_endian(&pre_read.code_retval[96..128]),
        U256::from(1_000u64)
    );
    let malformed_call = pre_chain
        .call(dpos_call_request(0, malformed_v1.clone()))
        .unwrap();
    assert_eq!(malformed_call.gas_used.as_u64(), 0);
    assert!(!malformed_call.code_err.is_empty());
    let pre_v2_call = pre_chain
        .call(dpos_call_request(
            0,
            DPOS_GET_UNDELEGATIONS_V2_SELECTOR.to_vec(),
        ))
        .unwrap();
    assert_eq!(pre_v2_call.gas_used.as_u64(), 0);
    assert_eq!(pre_v2_call.code_err, "Method not supported");

    let cornus_path = temp_db_path("native-undelegation-pages-cornus");
    let cornus_storage = Arc::new(Storage::new(Config::new(cornus_path.clone())).unwrap());
    let cornus_chain = FinalChain::new_with_rewards_config(
        cornus_storage.clone(),
        1_000_000.into(),
        0,
        vec![genesis_account(validator, initial_balance)],
        vec![genesis_validator(validator, U256::from(10_000u64))],
        dpos_config,
        FinalChainRewardsConfig {
            cornus_period: 1.into(),
            magnolia_period: 1.into(),
            cornus_delegation_locking_period: 0,
            ..Default::default()
        },
    )
    .unwrap();
    let v2_intrinsic = intrinsic_gas(&v2_page, false).unwrap();
    let malformed_v2 = DPOS_GET_UNDELEGATIONS_V2_SELECTOR.to_vec();
    let cornus_transactions = vec![
        test_transaction(TestTransactionInput {
            hash_byte: 0xc1,
            sender: validator,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 0,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: 200_000,
            data: undelegate_v2_input(validator, U256::from(1_000u64)),
            rlp: vec![0xc1, 0xc1],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0xc2,
            sender: validator,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 1,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: 200_000,
            data: v2_page.clone(),
            rlp: vec![0xc1, 0xc2],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0xc3,
            sender: validator,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 2,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: 200_000,
            data: cancel_undelegate_v2_input(validator, 1),
            rlp: vec![0xc1, 0xc3],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0xc4,
            sender: validator,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 3,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: 200_000,
            data: v2_page.clone(),
            rlp: vec![0xc1, 0xc4],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0xc5,
            sender: validator,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 4,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: 200_000,
            data: undelegate_v2_input(validator, U256::from(1_000u64)),
            rlp: vec![0xc1, 0xc5],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0xc6,
            sender: validator,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 5,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: 200_000,
            data: v2_page.clone(),
            rlp: vec![0xc1, 0xc6],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0xc7,
            sender: validator,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 6,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: 200_000,
            data: confirm_undelegate_v2_input(validator, 2),
            rlp: vec![0xc1, 0xc7],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0xc8,
            sender: validator,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 7,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: 200_000,
            data: v2_page.clone(),
            rlp: vec![0xc1, 0xc8],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0xc9,
            sender: validator,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 8,
            value: U256::one(),
            gas_price: U256::one(),
            gas_limit: 200_000,
            data: malformed_v2.clone(),
            rlp: vec![0xc1, 0xc9],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0xca,
            sender: validator,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 9,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: 200_000,
            data: malformed_v1.clone(),
            rlp: vec![0xc1, 0xca],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0xcb,
            sender: validator,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 10,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: v1_intrinsic - 1,
            data: v1_page.clone(),
            rlp: vec![0xc1, 0xcb],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0xcc,
            sender: validator,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 11,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: 200_000,
            data: v1_page,
            rlp: vec![0xc1, 0xcc],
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
        vec![1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 1]
    );
    assert_eq!(
        cornus_execution.receipts[1].gas_used.as_u64(),
        v2_intrinsic + 4 * DPOS_BATCH_GET_REWARDS_GAS
    );
    assert_eq!(cornus_execution.receipts[3].gas_used.as_u64(), v2_intrinsic);
    assert_eq!(
        cornus_execution.receipts[5].gas_used.as_u64(),
        v2_intrinsic + 4 * DPOS_BATCH_GET_REWARDS_GAS
    );
    assert_eq!(cornus_execution.receipts[7].gas_used.as_u64(), v2_intrinsic);
    assert_eq!(
        cornus_execution.receipts[8].gas_used.as_u64(),
        intrinsic_gas(&malformed_v2, false).unwrap()
    );
    assert_eq!(
        cornus_execution.receipts[10].gas_used.as_u64(),
        v1_intrinsic - 1
    );
    assert_eq!(cornus_execution.accounts.get(&validator).unwrap().nonce, 12);
    assert_eq!(
        (*cornus_execution
            .accounts
            .get(&DPOS_CONTRACT_ADDRESS)
            .unwrap()
            .balance
            .as_u256()),
        U256::from(9_000u64),
        "confirmation releases principal while reads never move custody"
    );
    let final_v2_page = cornus_chain
        .apply_dpos_undelegation_page_read(
            &cornus_execution.dpos_snapshot,
            1.into(),
            DposTransaction::GetUndelegationsV2(Ok(DposUndelegationPageRead {
                delegator: validator,
                batch: 0,
            })),
        )
        .unwrap();
    assert_eq!(
        static_dpos_page_header(&final_v2_page.code_retval),
        (0, true)
    );
    let restarted = decode_dpos_snapshot_rlp(
        &encode_dpos_snapshot_rlp(&cornus_execution.dpos_snapshot).unwrap(),
    )
    .unwrap();
    assert_eq!(
        cornus_chain
            .apply_dpos_undelegation_page_read(
                &restarted,
                1.into(),
                DposTransaction::GetUndelegationsV2(Ok(DposUndelegationPageRead {
                    delegator: validator,
                    batch: 0,
                })),
            )
            .unwrap(),
        final_v2_page
    );
    let mut cornus_nonpayable = dpos_call_request(1, malformed_v1);
    cornus_nonpayable.value = U256::one().into();
    let cornus_nonpayable = cornus_chain.call(cornus_nonpayable).unwrap();
    assert_eq!(cornus_nonpayable.gas_used.as_u64(), 0);
    assert_eq!(cornus_nonpayable.code_err, "DPoS method is not payable");

    drop(pre_chain);
    drop(pre_storage);
    drop(cornus_chain);
    drop(cornus_storage);
    let _ = std::fs::remove_dir_all(pre_path);
    let _ = std::fs::remove_dir_all(cornus_path);
}

#[test]
fn finalize_block_supports_undelegate_action() {
    let path = temp_db_path("finalize-dpos-undelegate");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let period = 1u64;
    let validator = [0x46; 20];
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
    let signing_key = SigningKey::from_slice(&[20u8; 32]).unwrap();
    let pbft_block = signed_pbft_block(&signing_key, period, 153);
    let undelegate_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xBA,
        sender: validator,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 0,
        value: U256::zero(),
        gas_price: U256::from(2u64),
        gas_limit: 100_000,
        data: undelegate_input(validator, U256::from(3_000u64)),
        rlp: vec![0xc1, 0xba],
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
        vec![genesis_account(validator, U256::from(1_000_000u64))],
        vec![genesis_validator(validator, U256::from(10_000u64))],
        genesis_dpos_config,
    )
    .unwrap();

    let (_header_rlp, receipts) = final_chain
        .finalize_block(pbft_block, vec![undelegate_tx.clone()], vec![])
        .unwrap();
    let undelegate_tx_gas =
        expected_native_contract_tx_gas(&final_chain, period.into(), &undelegate_tx);

    assert_eq!(
        receipt_fields(&receipts[0]),
        (1, undelegate_tx_gas, undelegate_tx_gas)
    );
    assert_eq!(
        final_chain
            .dpos_eligible_vote_count(period.into(), validator)
            .unwrap(),
        7
    );
    assert_eq!(
        final_chain
            .dpos_eligible_total_vote_count(period.into())
            .unwrap(),
        7
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}
