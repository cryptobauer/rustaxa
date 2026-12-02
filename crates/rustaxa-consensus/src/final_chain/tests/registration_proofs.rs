use super::*;

#[test]
fn finalize_block_registers_dpos_validator_snapshot() {
    let path = temp_db_path("finalize-dpos-register-validator");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let period = 1u64;
    let owner = [0x31; 20];
    let signing_key = SigningKey::from_slice(&[15u8; 32]).unwrap();
    let validator = address_from_signing_key(&signing_key).into();
    let proof = register_validator_proof(&signing_key, validator, None);
    let vrf_key = [0xA5; 32];
    let stake = U256::from(5_000u64);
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
    let pbft_block = signed_pbft_block(&signing_key, period, 140);
    let transaction_rlp = vec![0xc1, 0x91];
    let input = register_validator_input(
        validator,
        &proof,
        vrf_key,
        10,
        "test validator",
        "test endpoint",
    );
    let transaction = test_transaction(TestTransactionInput {
        hash_byte: 0xA7,
        sender: owner,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 0,
        value: stake,
        gas_price: U256::from(2u64),
        gas_limit: 150_000,
        data: input,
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
        200_000.into(),
        0,
        vec![genesis_account(owner, U256::from(1_000_000u64))],
        vec![],
        genesis_dpos_config.clone(),
    )
    .unwrap();

    let (_header_rlp, receipts) = final_chain
        .finalize_block(pbft_block, vec![transaction.clone()], vec![])
        .unwrap();
    let transaction_gas =
        expected_native_contract_tx_gas(&final_chain, period.into(), &transaction);

    assert_eq!(
        receipt_fields(&receipts[0]),
        (1, transaction_gas, transaction_gas)
    );
    let logs = receipt_logs(&receipts[0]);
    assert_eq!(logs.len(), 2);
    assert_eq!(
        logs[0],
        ReceiptLog {
            address: DPOS_CONTRACT_ADDRESS,
            topics: vec![DPOS_VALIDATOR_REGISTERED_TOPIC, address_topic(validator)],
            data: Vec::new(),
        }
    );
    assert_dpos_amount_log(
        &logs[1],
        DPOS_DELEGATED_TOPIC,
        vec![address_topic(owner), address_topic(validator)],
        stake,
    );
    assert_eq!(
        final_chain
            .dpos_eligible_vote_count(period.into(), validator)
            .unwrap(),
        5
    );
    assert_eq!(
        final_chain
            .dpos_eligible_total_vote_count(period.into())
            .unwrap(),
        5
    );
    assert!(
        final_chain
            .dpos_is_eligible(period.into(), validator)
            .unwrap()
    );
    assert_eq!(final_chain.vrf_key(validator).unwrap(), Some(vrf_key));
    let validator_info = final_chain
        .call(dpos_call_request(period, get_validator_input(validator)))
        .unwrap();
    assert_eq!(
        u256_from_big_endian(&validator_info.code_retval[32..64]),
        stake
    );
    assert_eq!(
        u256_from_big_endian(&validator_info.code_retval[96..128]),
        U256::from(10u64)
    );
    assert_eq!(
        &validator_info.code_retval[192..224],
        &abi_word_from_address(owner)
    );
    let register_topic_bloom = bloom_query_for_value(&DPOS_VALIDATOR_REGISTERED_TOPIC);
    assert_eq!(
        final_chain
            .with_block_bloom(&register_topic_bloom, period.into(), period.into())
            .unwrap(),
        vec![period.into()]
    );
    assert!(
        final_chain
            .with_block_bloom(
                &register_topic_bloom,
                (period + 1).into(),
                (period + 1).into()
            )
            .unwrap()
            .is_empty()
    );
    let pbft_author: [u8; 20] = address_from_signing_key(&signing_key).into();
    let author_bloom = bloom_query_for_value(&pbft_author);
    assert_eq!(
        final_chain
            .with_block_bloom(&author_bloom, period.into(), period.into())
            .unwrap(),
        vec![period.into()]
    );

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
    assert_eq!(
        final_chain
            .dpos_eligible_vote_count(period.into(), validator)
            .unwrap(),
        5
    );
    assert_eq!(final_chain.vrf_key(validator).unwrap(), Some(vrf_key));
    let facts = final_chain
        .dag_dpos_authorization_facts(period.into(), validator)
        .unwrap();
    assert_eq!(facts.vrf_key, Some(vrf_key));
    assert_eq!(facts.sender_eligible_vote_count, 5);
    assert_eq!(facts.eligibility_status, DAG_VERIFY_DPOS_STATUS_ELIGIBLE);
    assert_eq!(
        final_chain
            .with_block_bloom(
                &bloom_query_for_value(&DPOS_VALIDATOR_REGISTERED_TOPIC),
                period.into(),
                period.into()
            )
            .unwrap(),
        vec![period.into()]
    );
    let genesis_facts = final_chain
        .dag_dpos_authorization_facts(0.into(), validator)
        .unwrap();
    assert_eq!(genesis_facts.vrf_key, None);
    assert!(!genesis_facts.vrf_key_found);
    assert_eq!(
        genesis_facts.eligibility_status,
        DAG_VERIFY_DPOS_STATUS_NOT_CHECKED
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalize_block_registers_dpos_validator_with_wrong_proof_is_contract_failure() {
    let path = temp_db_path("finalize-dpos-register-validator-wrong-proof");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let period = 1u64;
    let owner = [0x31; 20];
    let pbft_signing_key = SigningKey::from_slice(&[15u8; 32]).unwrap();
    let proof_signing_key = SigningKey::from_slice(&[16u8; 32]).unwrap();
    let validator = address_from_signing_key(&pbft_signing_key).into();
    let proof = register_validator_proof(&proof_signing_key, validator, None);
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
    let pbft_block = signed_pbft_block(&pbft_signing_key, period, 140);
    let transaction = test_transaction(TestTransactionInput {
        hash_byte: 0xA7,
        sender: owner,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 0,
        value: U256::from(5_000u64),
        gas_price: U256::from(2u64),
        gas_limit: 150_000,
        data: register_validator_input(
            validator,
            &proof,
            [0xA5; 32],
            10,
            "wrong proof validator",
            "endpoint",
        ),
        rlp: vec![0xc1, 0x91],
    });
    write_period_data(
        &storage,
        period,
        &pbft_block,
        std::slice::from_ref(&transaction.rlp),
    );
    let final_chain = FinalChain::new(
        storage.clone(),
        200_000.into(),
        0,
        vec![genesis_account(owner, U256::from(1_000_000u64))],
        vec![],
        genesis_dpos_config,
    )
    .unwrap();

    let (_header_rlp, receipts) = final_chain
        .finalize_block(pbft_block, vec![transaction.clone()], vec![])
        .unwrap();

    let tx_gas = expected_native_contract_tx_gas(&final_chain, period.into(), &transaction);
    assert_eq!(receipts.len(), 1);
    assert_eq!(receipt_fields(&receipts[0]), (0, tx_gas, tx_gas));
    assert_eq!(receipt_logs(&receipts[0]).len(), 0);
    let snapshot = final_chain.dpos_snapshot(period.into()).unwrap();
    assert!(snapshot.total_stakes.is_empty());
    assert_eq!(
        (*final_chain
            .account(owner)
            .unwrap()
            .unwrap()
            .balance
            .as_u256()),
        U256::from(1_000_000u64) - U256::from(2u64) * U256::from(tx_gas)
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalize_block_registers_dpos_validator_with_invalid_proof_length_is_contract_failure() {
    let period = 1u64;
    let owner = [0x32; 20];
    let signing_key = SigningKey::from_slice(&[17u8; 32]).unwrap();
    let validator = address_from_signing_key(&signing_key).into();
    let proofs = vec![vec![0x11u8; 64], vec![0x11u8; 66], vec![]];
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
    let pbft_block = signed_pbft_block(&signing_key, period, 141);
    let gas_price = U256::from(2u64);

    for (case, proof) in proofs.into_iter().enumerate() {
        let path = temp_db_path(&format!(
            "finalize-dpos-register-validator-invalid-proof-length-{case}"
        ));
        let transaction = test_transaction(TestTransactionInput {
            hash_byte: 0xA7,
            sender: owner,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 0,
            value: U256::from(5_000u64),
            gas_price,
            gas_limit: 150_000,
            data: register_validator_input_with_raw_vrf(
                validator,
                &proof,
                &[0xA5; 32],
                10,
                "invalid proof length",
                "endpoint",
            ),
            rlp: vec![0xc1, 0x91],
        });

        let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
        write_period_data(
            &storage,
            period,
            &pbft_block,
            std::slice::from_ref(&transaction.rlp),
        );
        let final_chain = FinalChain::new(
            storage.clone(),
            200_000.into(),
            0,
            vec![genesis_account(owner, U256::from(1_000_000u64))],
            vec![],
            genesis_dpos_config.clone(),
        )
        .unwrap();
        let (_header_rlp, receipts) = final_chain
            .finalize_block(pbft_block.clone(), vec![transaction.clone()], vec![])
            .unwrap();
        let tx_gas = expected_native_contract_tx_gas(&final_chain, period.into(), &transaction);
        assert_eq!(receipts.len(), 1);
        assert_eq!(receipt_fields(&receipts[0]), (0, tx_gas, tx_gas));
        assert_eq!(receipt_logs(&receipts[0]).len(), 0);
        let snapshot = final_chain.dpos_snapshot(period.into()).unwrap();
        assert!(
            snapshot.total_stakes.is_empty(),
            "proof len {} should not insert stake",
            proof.len()
        );
        assert_eq!(
            *final_chain
                .account(owner)
                .unwrap()
                .unwrap()
                .balance
                .as_u256(),
            U256::from(1_000_000u64) - U256::from(2u64) * U256::from(tx_gas),
        );

        drop(final_chain);
        drop(storage);
        let _ = std::fs::remove_dir_all(path);
    }
}

#[test]
fn finalize_block_registers_dpos_validator_with_invalid_recovery_id_is_contract_failure() {
    let period = 1u64;
    let owner = [0x33; 20];
    let signing_key = SigningKey::from_slice(&[18u8; 32]).unwrap();
    let validator = address_from_signing_key(&signing_key).into();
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
    let pbft_block = signed_pbft_block(&signing_key, period, 142);

    for recovery_id in [26u8, 29u8] {
        let path = temp_db_path(&format!(
            "finalize-dpos-register-validator-invalid-recovery-id-{recovery_id}"
        ));
        let proof = register_validator_proof(&signing_key, validator, Some(recovery_id));
        let tx = test_transaction(TestTransactionInput {
            hash_byte: 0xA7,
            sender: owner,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 0,
            value: U256::from(5_000u64),
            gas_price: U256::from(2u64),
            gas_limit: 150_000,
            data: register_validator_input(
                validator,
                &proof,
                [0xA5; 32],
                10,
                "invalid recovery id",
                "endpoint",
            ),
            rlp: vec![0xc1, 0x91],
        });
        let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
        write_period_data(&storage, period, &pbft_block, std::slice::from_ref(&tx.rlp));
        let final_chain = FinalChain::new(
            storage.clone(),
            200_000.into(),
            0,
            vec![genesis_account(owner, U256::from(1_000_000u64))],
            vec![],
            genesis_dpos_config.clone(),
        )
        .unwrap();
        let (_header_rlp, receipts) = final_chain
            .finalize_block(pbft_block.clone(), vec![tx.clone()], vec![])
            .unwrap();
        let tx_gas = expected_native_contract_tx_gas(&final_chain, period.into(), &tx);
        assert_eq!(receipts.len(), 1);
        assert_eq!(
            receipt_fields(&receipts[0]),
            (0, tx_gas, tx_gas),
            "v-byte {recovery_id} should fail"
        );
        assert!(receipt_logs(&receipts[0]).is_empty());
        assert!(
            final_chain
                .dpos_snapshot(period.into())
                .unwrap()
                .total_stakes
                .is_empty(),
            "v-byte {recovery_id} should leave zero stake rows"
        );
        drop(final_chain);
        drop(storage);
        let _ = std::fs::remove_dir_all(path);
    }
}
