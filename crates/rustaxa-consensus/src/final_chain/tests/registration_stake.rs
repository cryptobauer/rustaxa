use super::*;

#[test]
fn finalize_block_registers_dpos_validator_duplicate_in_same_block_is_contract_failure_and_continues()
 {
    let path = temp_db_path("finalize-dpos-register-validator-duplicate");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let period = 1u64;
    let owner = [0x34; 20];
    let signing_key = SigningKey::from_slice(&[19u8; 32]).unwrap();
    let validator = address_from_signing_key(&signing_key).into();
    let proof = register_validator_proof(&signing_key, validator, None);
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
    let pbft_block = signed_pbft_block(&signing_key, period, 143);

    let first = test_transaction(TestTransactionInput {
        hash_byte: 0xA7,
        sender: owner,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 0,
        value: U256::from(5_000u64),
        gas_price: U256::from(2u64),
        gas_limit: 150_000,
        data: register_validator_input(validator, &proof, [0xA5; 32], 10, "first", "endpoint"),
        rlp: vec![0xc1, 0x91],
    });
    let second = test_transaction(TestTransactionInput {
        hash_byte: 0xA8,
        sender: owner,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 1,
        value: U256::from(1_000u64),
        gas_price: U256::from(2u64),
        gas_limit: 150_000,
        data: register_validator_input(validator, &proof, [0xA6; 32], 10, "second", "endpoint"),
        rlp: vec![0xc1, 0x92],
    });
    write_period_data(
        &storage,
        period,
        &pbft_block,
        &[first.rlp.clone(), second.rlp.clone()],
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

    let first_gas = expected_native_contract_tx_gas(&final_chain, period.into(), &first);
    let second_gas = expected_native_contract_tx_gas(&final_chain, period.into(), &second);
    let (_header_rlp, receipts) = final_chain
        .finalize_block(pbft_block, vec![first, second], vec![])
        .unwrap();
    assert_eq!(receipts.len(), 2);
    assert_eq!(receipt_fields(&receipts[0]), (1, first_gas, first_gas));
    assert_eq!(
        receipt_fields(&receipts[1]),
        (0, second_gas, first_gas + second_gas)
    );
    assert_eq!(
        final_chain
            .dpos_eligible_total_vote_count(period.into())
            .unwrap(),
        5
    );

    let snapshot = final_chain.dpos_snapshot(period.into()).unwrap();
    assert_eq!(
        u256_from_big_endian(
            &snapshot
                .total_stakes
                .get(&validator)
                .expect("validator should be present")
                .to_snapshot_bytes()
        ),
        U256::from(5_000u64)
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalize_block_registers_dpos_validator_rejects_stake_boundaries_and_allows_zero_when_min_is_zero()
 {
    let path = temp_db_path("finalize-dpos-register-validator-stake-boundaries-below-min");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let period = 1u64;
    let owner = [0x35; 20];
    let signing_key = SigningKey::from_slice(&[20u8; 32]).unwrap();
    let validator = address_from_signing_key(&signing_key).into();
    let proof = register_validator_proof(&signing_key, validator, None);
    let genesis_dpos_config = GenesisDposConfig {
        eligibility_balance_threshold: DposTokenAmount::from(U256::from(1_000u64)),
        vote_eligibility_balance_step: DposTokenAmount::from(U256::from(1_000u64)),
        validator_maximum_stake: DposTokenAmount::from(U256::from(5_000u64)),
        minimum_deposit: DposTokenAmount::from(U256::from(1_000u64)),
        commission_change_delta: 0,
        commission_change_frequency: 0,
        delegation_delay: 0,
        dag_vdf_sortition_total_vote_count_until_period: 0.into(),
    };
    let pbft_block = signed_pbft_block(&signing_key, period, 144);

    let below_minimum = test_transaction(TestTransactionInput {
        hash_byte: 0xA7,
        sender: owner,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 0,
        value: U256::from(500u64),
        gas_price: U256::from(2u64),
        gas_limit: 150_000,
        data: register_validator_input(validator, &proof, [0xA5; 32], 10, "below min", "endpoint"),
        rlp: vec![0xc1, 0x91],
    });
    write_period_data(
        &storage,
        period,
        &pbft_block,
        std::slice::from_ref(&below_minimum.rlp),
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
    let tx_gas = expected_native_contract_tx_gas(&final_chain, period.into(), &below_minimum);
    let (_header_rlp, receipts) = final_chain
        .finalize_block(pbft_block.clone(), vec![below_minimum.clone()], vec![])
        .unwrap();
    assert_eq!(receipts.len(), 1);
    assert_eq!(receipt_fields(&receipts[0]), (0, tx_gas, tx_gas));
    assert!(
        final_chain
            .dpos_snapshot(period.into())
            .unwrap()
            .total_stakes
            .is_empty(),
        "below minimum deposit should not insert validator"
    );

    drop(final_chain);
    drop(storage);

    let zero_stake_path = temp_db_path("finalize-dpos-register-validator-stake-boundaries-zero");
    let storage = Arc::new(Storage::new(Config::new(zero_stake_path.clone())).unwrap());
    let genesis_dpos_config = GenesisDposConfig {
        minimum_deposit: DposTokenAmount::zero(),
        ..genesis_dpos_config
    };
    let zero_stake = test_transaction(TestTransactionInput {
        hash_byte: 0xA8,
        sender: owner,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 0,
        value: U256::zero(),
        gas_price: U256::from(2u64),
        gas_limit: 150_000,
        data: register_validator_input(validator, &proof, [0xA6; 32], 10, "zero stake", "endpoint"),
        rlp: vec![0xc1, 0x92],
    });
    write_period_data(
        &storage,
        period,
        &pbft_block,
        std::slice::from_ref(&zero_stake.rlp),
    );
    let final_chain = FinalChain::new(
        storage.clone(),
        500_000.into(),
        0,
        vec![genesis_account(owner, U256::from(1_000_000u64))],
        vec![],
        genesis_dpos_config,
    )
    .unwrap();
    let (_header_rlp, receipts) = final_chain
        .finalize_block(pbft_block, vec![zero_stake.clone()], vec![])
        .unwrap();
    let zero_gas = expected_native_contract_tx_gas(&final_chain, period.into(), &zero_stake);
    assert_eq!(receipts.len(), 1);
    assert_eq!(receipt_fields(&receipts[0]), (1, zero_gas, zero_gas));
    assert_eq!(receipt_logs(&receipts[0]).len(), 1);
    let snapshot = final_chain.dpos_snapshot(period.into()).unwrap();
    assert!(!snapshot.delegations.contains_key(&validator));
    assert!(!snapshot.delegation_reward_cursors.contains_key(&validator));
    assert!(!snapshot.delegator_validators.contains_key(&owner));
    assert_eq!(
        final_chain
            .dpos_eligible_vote_count(period.into(), validator)
            .unwrap(),
        0
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
    let _ = std::fs::remove_dir_all(zero_stake_path);
}

#[test]
fn finalize_block_registers_dpos_validator_rejects_metadata_and_vrf_length_boundaries() {
    let path = temp_db_path("finalize-dpos-register-validator-metadata-vrf-boundaries");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let period = 1u64;
    let owner = [0x36; 20];
    let signing_key = SigningKey::from_slice(&[21u8; 32]).unwrap();
    let validator = address_from_signing_key(&signing_key).into();
    let proof = register_validator_proof(&signing_key, validator, None);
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
    let pbft_block = signed_pbft_block(&signing_key, period, 145);
    let long_description = "x".repeat(DPOS_MAX_DESCRIPTION_LENGTH + 1);
    let long_endpoint = "y".repeat(DPOS_MAX_ENDPOINT_LENGTH + 1);
    let too_long_desc_tx = test_transaction(TestTransactionInput {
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
            &long_description,
            "endpoint",
        ),
        rlp: vec![0xc1, 0x91],
    });
    let too_long_endpoint_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xA8,
        sender: owner,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 1,
        value: U256::from(5_000u64),
        gas_price: U256::from(2u64),
        gas_limit: 150_000,
        data: register_validator_input(
            validator,
            &proof,
            [0xA5; 32],
            10,
            "description",
            &long_endpoint,
        ),
        rlp: vec![0xc1, 0x92],
    });
    let bad_vrf_len_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xA9,
        sender: owner,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 2,
        value: U256::from(5_000u64),
        gas_price: U256::from(2u64),
        gas_limit: 150_000,
        data: register_validator_input_with_raw_vrf(
            validator,
            &proof,
            &[0xA6; 31],
            10,
            "description",
            "endpoint",
        ),
        rlp: vec![0xc1, 0x93],
    });
    write_period_data(
        &storage,
        period,
        &pbft_block,
        &[
            too_long_desc_tx.rlp.clone(),
            too_long_endpoint_tx.rlp.clone(),
            bad_vrf_len_tx.rlp.clone(),
        ],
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
    let desc_gas = expected_native_contract_tx_gas(&final_chain, period.into(), &too_long_desc_tx);
    let endpoint_gas =
        expected_native_contract_tx_gas(&final_chain, period.into(), &too_long_endpoint_tx);
    let vrf_gas = expected_native_contract_tx_gas(&final_chain, period.into(), &bad_vrf_len_tx);
    let transactions = vec![too_long_desc_tx, too_long_endpoint_tx, bad_vrf_len_tx];
    let (_header_rlp, receipts) = final_chain
        .finalize_block(pbft_block, transactions, vec![])
        .unwrap();
    assert_eq!(receipts.len(), 3);
    assert_eq!(receipt_fields(&receipts[0]), (0, desc_gas, desc_gas));
    assert_eq!(
        receipt_fields(&receipts[1]),
        (0, endpoint_gas, desc_gas + endpoint_gas)
    );
    assert_eq!(
        receipt_fields(&receipts[2]),
        (0, vrf_gas, desc_gas + endpoint_gas + vrf_gas)
    );
    assert!(
        final_chain
            .dpos_snapshot(period.into())
            .unwrap()
            .total_stakes
            .is_empty()
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalize_block_registers_dpos_validator_rejects_stake_max_plus_one_and_accepts_exact_max() {
    let path = temp_db_path("finalize-dpos-register-validator-stake-max");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let period = 1u64;
    let owner = [0x37; 20];
    let above_max_key = SigningKey::from_slice(&[23u8; 32]).unwrap();
    let above_max_validator = address_from_signing_key(&above_max_key).into();
    let above_max_proof = register_validator_proof(&above_max_key, above_max_validator, None);
    let exact_max_key = SigningKey::from_slice(&[24u8; 32]).unwrap();
    let exact_max_validator = address_from_signing_key(&exact_max_key).into();
    let exact_max_proof = register_validator_proof(&exact_max_key, exact_max_validator, None);
    let max_stake = U256::from(10_000u64);
    let genesis_dpos_config = GenesisDposConfig {
        eligibility_balance_threshold: DposTokenAmount::from(U256::from(1_000u64)),
        vote_eligibility_balance_step: DposTokenAmount::from(U256::from(1_000u64)),
        validator_maximum_stake: DposTokenAmount::from(U256::from(10_000u64)),
        minimum_deposit: DposTokenAmount::zero(),
        commission_change_delta: 0,
        commission_change_frequency: 0,
        delegation_delay: 0,
        dag_vdf_sortition_total_vote_count_until_period: 0.into(),
    };
    let pbft_block = signed_pbft_block(&above_max_key, period, 146);

    let too_high_stake_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xC0,
        sender: owner,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 0,
        value: U256::from(10_001u64),
        gas_price: U256::from(2u64),
        gas_limit: 150_000,
        data: register_validator_input(
            above_max_validator,
            &above_max_proof,
            [0xA5; 32],
            10,
            "above max",
            "endpoint",
        ),
        rlp: vec![0xc1, 0xc0],
    });
    let exact_max_stake_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xC1,
        sender: owner,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 1,
        value: max_stake,
        gas_price: U256::from(2u64),
        gas_limit: 150_000,
        data: register_validator_input(
            exact_max_validator,
            &exact_max_proof,
            [0xA6; 32],
            10,
            "exact max",
            "endpoint",
        ),
        rlp: vec![0xc1, 0xc1],
    });
    write_period_data(
        &storage,
        period,
        &pbft_block,
        &[
            too_high_stake_tx.rlp.clone(),
            exact_max_stake_tx.rlp.clone(),
        ],
    );
    let final_chain = FinalChain::new(
        storage.clone(),
        300_000.into(),
        0,
        vec![genesis_account(owner, U256::from(1_000_000u64))],
        vec![],
        genesis_dpos_config,
    )
    .unwrap();
    let txs = vec![too_high_stake_tx, exact_max_stake_tx];
    let high_stake_gas = expected_native_contract_tx_gas(&final_chain, period.into(), &txs[0]);
    let exact_stake_gas = expected_native_contract_tx_gas(&final_chain, period.into(), &txs[1]);
    let (_header_rlp, receipts) = final_chain.finalize_block(pbft_block, txs, vec![]).unwrap();
    assert_eq!(receipts.len(), 2);
    assert_eq!(
        receipt_fields(&receipts[0]),
        (0, high_stake_gas, high_stake_gas)
    );
    assert_eq!(
        receipt_fields(&receipts[1]),
        (1, exact_stake_gas, high_stake_gas + exact_stake_gas)
    );
    assert_eq!(
        u256_from_big_endian(
            &final_chain
                .dpos_snapshot(period.into())
                .unwrap()
                .total_stakes
                .get(&exact_max_validator)
                .expect("exact max stake validator should be present")
                .to_snapshot_bytes()
        ),
        max_stake
    );
    assert!(
        !final_chain
            .dpos_snapshot(period.into())
            .unwrap()
            .total_stakes
            .contains_key(&above_max_validator)
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}
