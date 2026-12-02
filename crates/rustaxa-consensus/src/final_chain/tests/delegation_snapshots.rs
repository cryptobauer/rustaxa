use super::*;

#[test]
fn dpos_call_reads_current_snapshot_with_delegation_delay() {
    let path = temp_db_path("dpos-call-current-snapshot");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let period = 1u64;
    let sender = [0x31; 20];
    let receiver = [0x32; 20];
    let dag_author = [0x33; 20];
    let genesis_validator = genesis_validator(dag_author, U256::from(10_000u64));
    let signing_key = SigningKey::from_slice(&[13u8; 32]).unwrap();
    let pbft_block = signed_pbft_block(&signing_key, period, 122);
    let transaction_rlp = vec![0xc1, 0x86];
    let transaction = test_transaction(TestTransactionInput {
        hash_byte: 0xF7,
        sender,
        receiver: Some(receiver),
        nonce: 0,
        value: U256::from(1u64),
        gas_price: U256::from(2u64),
        gas_limit: 50_000,
        data: vec![],
        rlp: transaction_rlp.clone(),
    });
    write_period_data(
        &storage,
        period,
        &pbft_block,
        std::slice::from_ref(&transaction_rlp),
    );
    let final_chain = FinalChain::new(
        storage.clone(),
        100_000.into(),
        0,
        vec![genesis_account(sender, U256::from(1_000_000u64))],
        vec![genesis_validator],
        GenesisDposConfig {
            eligibility_balance_threshold: DposTokenAmount::from(U256::from(1_000u64)),
            vote_eligibility_balance_step: DposTokenAmount::from(U256::from(1_000u64)),
            validator_maximum_stake: DposTokenAmount::from(U256::from(30_000u64)),
            minimum_deposit: DposTokenAmount::zero(),
            commission_change_delta: 0,
            commission_change_frequency: 0,
            delegation_delay: 5,
            dag_vdf_sortition_total_vote_count_until_period: 0.into(),
        },
    )
    .unwrap();

    let (_header_rlp, receipts) = final_chain
        .finalize_block(
            pbft_block,
            vec![transaction.clone()],
            vec![FinalizationDagBlock {
                author: dag_author,
                difficulty: 0,
                transaction_hashes: vec![transaction.hash],
            }],
        )
        .unwrap();
    let validator_info = final_chain
        .call(dpos_call_request(period, get_validator_input(dag_author)))
        .unwrap();

    assert_eq!(
        u256_from_big_endian(&validator_info.code_retval[64..96]),
        U256::from(receipt_fields(&receipts[0]).1 * 2)
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn dpos_snapshot_with_delegation_delay_persists_through_restart() {
    let path = temp_db_path("dpos-delegation-delay-restart");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let period_one = 1u64;
    let period_two = 2u64;
    let period_three = 3u64;
    let owner = [0x01; 20];
    let signing_key = SigningKey::from_slice(&[0x77; 32]).unwrap();
    let validator = address_from_signing_key(&signing_key).into();
    let proof = register_validator_proof(&signing_key, validator, None);
    let genesis_dpos_config = GenesisDposConfig {
        eligibility_balance_threshold: DposTokenAmount::from(U256::from(1_000u64)),
        vote_eligibility_balance_step: DposTokenAmount::from(U256::from(1_000u64)),
        validator_maximum_stake: DposTokenAmount::from(U256::from(30_000u64)),
        minimum_deposit: DposTokenAmount::zero(),
        commission_change_delta: 0,
        commission_change_frequency: 0,
        delegation_delay: 2,
        dag_vdf_sortition_total_vote_count_until_period: 0.into(),
    };

    let block_one = signed_pbft_block(&signing_key, period_one, 101);
    let block_two = signed_pbft_block(&signing_key, period_two, 102);
    let block_three = signed_pbft_block(&signing_key, period_three, 103);

    let register_input = register_validator_input(
        validator,
        &proof,
        [0xA5; 32],
        10,
        "delegation delay validator",
        "delegation delay endpoint",
    );
    let register_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xE1,
        sender: owner,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 0,
        value: U256::from(5_000u64),
        gas_price: U256::from(2u64),
        gas_limit: 150_000,
        data: register_input,
        rlp: vec![0xc1, 0xe1],
    });
    let delegate_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xE2,
        sender: owner,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 1,
        value: U256::from(1_000u64),
        gas_price: U256::from(2u64),
        gas_limit: 100_000,
        data: delegate_input(validator),
        rlp: vec![0xc1, 0xe2],
    });

    write_period_data(
        &storage,
        period_one,
        &block_one,
        std::slice::from_ref(&register_tx.rlp),
    );
    write_period_data(
        &storage,
        period_two,
        &block_two,
        std::slice::from_ref(&delegate_tx.rlp),
    );
    write_period_data(&storage, period_three, &block_three, &[]);

    let final_chain = FinalChain::new(
        storage.clone(),
        300_000.into(),
        0,
        vec![genesis_account(owner, U256::from(1_000_000u64))],
        vec![],
        genesis_dpos_config.clone(),
    )
    .unwrap();

    let _ = final_chain
        .finalize_block(block_one, vec![register_tx], vec![])
        .unwrap();
    let _ = final_chain
        .finalize_block(block_two, vec![delegate_tx], vec![])
        .unwrap();

    let period_one_final_snapshot = final_chain
        .dpos_snapshot_at_finalized_block(period_one.into())
        .unwrap();
    let period_two_final_snapshot = final_chain
        .dpos_snapshot_at_finalized_block(period_two.into())
        .unwrap();
    let delayed_period_two_snapshot = final_chain.dpos_snapshot(period_two.into()).unwrap();
    assert_eq!(
        u256_from_big_endian(
            &period_one_final_snapshot
                .total_stakes
                .get(&validator)
                .expect("missing validator stake in block-one finalized snapshot")
                .to_snapshot_bytes(),
        ),
        U256::from(5_000u64)
    );
    assert_eq!(period_one_final_snapshot.total_vote_count, 5);
    assert_eq!(
        u256_from_big_endian(
            &period_two_final_snapshot
                .total_stakes
                .get(&validator)
                .expect("missing validator stake in block-two finalized snapshot")
                .to_snapshot_bytes(),
        ),
        U256::from(6_000u64),
    );
    assert_eq!(period_two_final_snapshot.total_vote_count, 6);
    assert_eq!(delayed_period_two_snapshot.total_stakes.len(), 0);

    drop(final_chain);
    drop(storage);

    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let final_chain = FinalChain::new(
        storage.clone(),
        300_000.into(),
        0,
        vec![genesis_account(owner, U256::from(1_000_000u64))],
        vec![],
        genesis_dpos_config,
    )
    .unwrap();

    assert_eq!(final_chain.last_block_number().unwrap(), period_two);
    let reloaded_period_two_snapshot = final_chain
        .dpos_snapshot_at_finalized_block(period_two.into())
        .unwrap();
    assert_eq!(
        u256_from_big_endian(
            &reloaded_period_two_snapshot
                .total_stakes
                .get(&validator)
                .expect("missing validator stake in reloaded block-two snapshot")
                .to_snapshot_bytes(),
        ),
        U256::from(6_000u64),
    );
    assert_eq!(reloaded_period_two_snapshot.total_vote_count, 6);

    let (_, _receipts) = final_chain
        .finalize_block(block_three, vec![], vec![])
        .unwrap();

    let persisted_period_three_snapshot = final_chain
        .dpos_snapshot_at_finalized_block(period_three.into())
        .unwrap();
    let delayed_period_three_snapshot = final_chain.dpos_snapshot(period_three.into()).unwrap();
    assert_eq!(
        u256_from_big_endian(
            &persisted_period_three_snapshot
                .total_stakes
                .get(&validator)
                .expect("missing validator stake in persisted block-three snapshot")
                .to_snapshot_bytes(),
        ),
        U256::from(6_000u64),
    );
    assert_eq!(persisted_period_three_snapshot.total_vote_count, 6);
    assert_eq!(
        u256_from_big_endian(
            &delayed_period_three_snapshot
                .total_stakes
                .get(&validator)
                .expect("missing validator stake in delayed block-three snapshot")
                .to_snapshot_bytes(),
        ),
        U256::from(5_000u64),
    );
    assert_eq!(delayed_period_three_snapshot.total_vote_count, 5);

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalize_block_supports_delegate_action() {
    let path = temp_db_path("finalize-dpos-delegate");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let period = 1u64;
    let owner = [0x41; 20];
    let signing_key = SigningKey::from_slice(&[18u8; 32]).unwrap();
    let validator = address_from_signing_key(&signing_key).into();
    let proof = register_validator_proof(&signing_key, validator, None);
    let owner_balance_before = U256::from(1_000_000u64);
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
    let pbft_block = signed_pbft_block(&signing_key, period, 151);

    let register_input = register_validator_input(
        validator,
        &proof,
        [0xA5; 32],
        10,
        "delegate vote",
        "delegate endpoint",
    );
    let register_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xA8,
        sender: owner,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 0,
        value: U256::from(5_000u64),
        gas_price: U256::from(2u64),
        gas_limit: 150_000,
        data: register_input,
        rlp: vec![0xc1, 0x90],
    });

    let delegate_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xA9,
        sender: owner,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 1,
        value: U256::from(4_000u64),
        gas_price: U256::from(2u64),
        gas_limit: 100_000,
        data: delegate_input(validator),
        rlp: vec![0xc1, 0x91],
    });

    write_period_data(
        &storage,
        period,
        &pbft_block,
        &[register_tx.rlp.clone(), delegate_tx.rlp.clone()],
    );
    let final_chain = FinalChain::new(
        storage.clone(),
        300_000.into(),
        0,
        vec![genesis_account(owner, owner_balance_before)],
        vec![],
        genesis_dpos_config,
    )
    .unwrap();
    let dpos_contract_balance_before = balance_of(&final_chain, DPOS_CONTRACT_ADDRESS);

    let (_header_rlp, receipts) = final_chain
        .finalize_block(
            pbft_block,
            vec![register_tx.clone(), delegate_tx.clone()],
            vec![],
        )
        .unwrap();
    let register_tx_gas =
        expected_native_contract_tx_gas(&final_chain, period.into(), &register_tx);
    let delegate_tx_gas =
        expected_native_contract_tx_gas(&final_chain, period.into(), &delegate_tx);
    let delegate_tx_cumulative_gas = register_tx_gas + delegate_tx_gas;

    assert_eq!(receipts.len(), 2);
    assert_eq!(
        receipt_fields(&receipts[0]),
        (1, register_tx_gas, register_tx_gas)
    );
    assert_eq!(
        receipt_fields(&receipts[1]),
        (1, delegate_tx_gas, delegate_tx_cumulative_gas)
    );
    let delegate_logs = receipt_logs(&receipts[1]);
    assert_eq!(delegate_logs.len(), 1);
    assert_dpos_amount_log(
        &delegate_logs[0],
        DPOS_DELEGATED_TOPIC,
        vec![address_topic(owner), address_topic(validator)],
        U256::from(4_000u64),
    );
    assert_eq!(
        final_chain
            .dpos_eligible_vote_count(period.into(), validator)
            .unwrap(),
        9
    );
    assert_eq!(
        final_chain
            .dpos_eligible_total_vote_count(period.into())
            .unwrap(),
        9
    );
    assert_eq!(
        u256_from_big_endian(
            &final_chain
                .call(dpos_call_request(period, get_validator_input(validator)))
                .unwrap()
                .code_retval[32..64],
        ),
        U256::from(9_000u64)
    );
    let owner_balance_after = balance_of(&final_chain, owner);
    assert_eq!(
        owner_balance_after,
        owner_balance_before
            - (U256::from(2) * U256::from(register_tx_gas + delegate_tx_gas)
                + U256::from(9_000u64))
    );
    let dpos_contract_balance_after = balance_of(&final_chain, DPOS_CONTRACT_ADDRESS);
    assert_eq!(
        dpos_contract_balance_after - dpos_contract_balance_before,
        U256::from(9_000u64)
    );
    assert_eq!(final_chain.account(owner).unwrap().unwrap().nonce, 2);

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalize_block_delegate_to_missing_validator_is_contract_failure_and_rolls_back() {
    let path = temp_db_path("finalize-dpos-delegate-missing-validator");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let period = 1u64;
    let owner = [0x43; 20];
    let missing_validator = [0x50; 20];
    let owner_balance_before = U256::from(1_000_000u64);
    let gas_price = U256::from(3u64);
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
    let signing_key = SigningKey::from_slice(&[19u8; 32]).unwrap();
    let pbft_block = signed_pbft_block(&signing_key, period, 153);

    let delegate_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xAA,
        sender: owner,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 0,
        value: U256::from(4_000u64),
        gas_price,
        gas_limit: 100_000,
        data: delegate_input(missing_validator),
        rlp: vec![0xc1, 0xaa],
    });
    write_period_data(
        &storage,
        period,
        &pbft_block,
        std::slice::from_ref(&delegate_tx.rlp),
    );
    let final_chain = FinalChain::new(
        storage.clone(),
        300_000.into(),
        0,
        vec![genesis_account(owner, owner_balance_before)],
        vec![],
        genesis_dpos_config,
    )
    .unwrap();
    let dpos_contract_balance_before = balance_of(&final_chain, DPOS_CONTRACT_ADDRESS);

    let (_header_rlp, receipts) = final_chain
        .finalize_block(pbft_block, vec![delegate_tx.clone()], vec![])
        .unwrap();
    let tx_gas = expected_native_contract_tx_gas(&final_chain, period.into(), &delegate_tx);

    assert_eq!(receipts.len(), 1);
    assert_eq!(receipt_fields(&receipts[0]), (0, tx_gas, tx_gas));
    assert!(receipt_logs(&receipts[0]).is_empty());
    assert_eq!(
        balance_of(&final_chain, DPOS_CONTRACT_ADDRESS),
        dpos_contract_balance_before
    );
    let owner_account = final_chain.account(owner).unwrap().unwrap();
    assert_eq!(owner_account.nonce, 1);
    assert_eq!(
        *owner_account.balance.as_u256(),
        owner_balance_before - U256::from(tx_gas) * gas_price
    );
    let snapshot = final_chain.dpos_snapshot(period.into()).unwrap();
    assert!(snapshot.total_stakes.is_empty());
    assert!(snapshot.delegations.is_empty());
    assert_eq!(
        final_chain
            .dpos_eligible_vote_count(period.into(), missing_validator)
            .unwrap(),
        0
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}
