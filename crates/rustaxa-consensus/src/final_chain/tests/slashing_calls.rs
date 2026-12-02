use super::*;

#[test]
fn eligibility_reads_use_delayed_threshold_and_jail_expiry_state() {
    let path = temp_db_path("eligibility-read-delayed-jail");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let validator = [0x17; 20];
    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        1_000_000.into(),
        0,
        vec![],
        vec![genesis_validator(validator, U256::from(1_000u64))],
        GenesisDposConfig {
            eligibility_balance_threshold: DposTokenAmount::from(U256::from(1_000u64)),
            vote_eligibility_balance_step: DposTokenAmount::from(U256::from(1_000u64)),
            validator_maximum_stake: DposTokenAmount::from(U256::from(10_000u64)),
            delegation_delay: 1,
            ..Default::default()
        },
        FinalChainRewardsConfig {
            magnolia_period: 0.into(),
            cacti_period: 0.into(),
            cornus_period: 0.into(),
            ..Default::default()
        },
    )
    .unwrap();

    let mut delayed = final_chain.dpos_snapshot(0.into()).unwrap();
    delayed.slashing_jail_blocks.insert(validator, 0);
    delayed.slashing_jailed_validators.push(validator);
    let after_expiry = delayed.clone();
    {
        let mut snapshots = final_chain.dpos_snapshots.lock().unwrap();
        snapshots.insert(0.into(), delayed.clone());
        snapshots.insert(1.into(), after_expiry);
    }

    let jailed = final_chain
        .call(dpos_call_request(
            1u64,
            dpos_eligibility_address_input(DPOS_IS_VALIDATOR_ELIGIBLE_SELECTOR, validator),
        ))
        .unwrap();
    assert_eq!(u256_from_big_endian(&jailed.code_retval), U256::zero());
    let jailed_votes = final_chain
        .call(dpos_call_request(
            1u64,
            dpos_eligibility_address_input(DPOS_GET_VALIDATOR_ELIGIBLE_VOTES_SELECTOR, validator),
        ))
        .unwrap();
    assert_eq!(
        u256_from_big_endian(&jailed_votes.code_retval),
        U256::zero()
    );

    let expired = final_chain
        .call(dpos_call_request(
            2,
            dpos_eligibility_address_input(DPOS_IS_VALIDATOR_ELIGIBLE_SELECTOR, validator),
        ))
        .unwrap();
    assert_eq!(u256_from_big_endian(&expired.code_retval), U256::one());

    let mut current = delayed.clone();
    current
        .total_stakes
        .insert(validator, stored_amount(U256::zero()));
    current.vote_counts.insert(validator, 0);
    current.total_vote_count = 0;
    let frozen_read = final_chain
        .apply_dpos_eligibility_read(
            &delayed,
            1.into(),
            DposTransaction::GetValidatorEligibleVotesCount(Ok(validator)),
        )
        .unwrap();
    let current_read = final_chain
        .apply_dpos_eligibility_read(
            &current,
            1.into(),
            DposTransaction::GetValidatorEligibleVotesCount(Ok(validator)),
        )
        .unwrap();
    assert_eq!(u256_from_big_endian(&frozen_read.code_retval), U256::one());
    assert_eq!(
        u256_from_big_endian(&current_read.code_retval),
        U256::zero()
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalize_block_executes_slashing_at_nonzero_activation_boundary() {
    assert_finalize_block_executes_slashing(1, 1);
}

#[test]
fn finalize_block_executes_slashing_when_hardforks_activate_at_zero() {
    assert_finalize_block_executes_slashing(0, 0);
}

#[test]
fn finalize_block_does_not_double_charge_duplicate_slashing_proof_value() {
    finalize_block_does_not_double_charge_duplicate_slashing_proof_value_for_stage(
        rustaxa_types::evm_correction::CorrectionStage::Historical,
    );
}

#[test]
fn finalize_block_executes_slashing_reads_with_value_and_failure_rollback() {
    let path = temp_db_path("finalize-slashing-read-transactions");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let sender = [0x81; 20];
    let validator = [0x82; 20];
    let period = 1u64;
    let block_signing_key = SigningKey::from_slice(&[0x83; 32]).unwrap();
    let pbft = signed_pbft_block(&block_signing_key, period, 245);
    let gas_price = U256::one();

    let jail_value = U256::from(111u64);
    let jailed_value = U256::from(222u64);
    let malformed_value = U256::from(333u64);
    let oog_value = U256::from(444u64);
    let jail_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xE1,
        sender,
        receiver: Some(SLASHING_CONTRACT_ADDRESS),
        nonce: 0,
        value: jail_value,
        gas_price,
        gas_limit: 100_000,
        data: get_jail_block_input(validator),
        rlp: vec![0xc1, 0xe1],
    });
    let mut jailed_input = get_jailed_validators_input();
    jailed_input.extend_from_slice(&[0xaa, 0xbb]);
    let jailed_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xE2,
        sender,
        receiver: Some(SLASHING_CONTRACT_ADDRESS),
        nonce: 1,
        value: jailed_value,
        gas_price,
        gas_limit: 100_000,
        data: jailed_input,
        rlp: vec![0xc1, 0xe2],
    });
    let malformed_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xE3,
        sender,
        receiver: Some(SLASHING_CONTRACT_ADDRESS),
        nonce: 2,
        value: malformed_value,
        gas_price,
        gas_limit: 100_000,
        data: SLASHING_GET_JAIL_BLOCK_SELECTOR.to_vec(),
        rlp: vec![0xc1, 0xe3],
    });
    let oog_input = get_jail_block_input(validator);
    let oog_intrinsic_gas = intrinsic_gas(&oog_input, false).unwrap();
    let oog_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xE4,
        sender,
        receiver: Some(SLASHING_CONTRACT_ADDRESS),
        nonce: 3,
        value: oog_value,
        gas_price,
        gas_limit: oog_intrinsic_gas,
        data: oog_input,
        rlp: vec![0xc1, 0xe4],
    });
    let transactions = vec![
        jail_tx.clone(),
        jailed_tx.clone(),
        malformed_tx.clone(),
        oog_tx.clone(),
    ];
    write_period_data(
        &storage,
        period,
        &pbft,
        &transactions
            .iter()
            .map(|transaction| transaction.rlp.clone())
            .collect::<Vec<_>>(),
    );
    let initial_balance = U256::from(2_000_000u64);
    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        500_000.into(),
        0,
        vec![genesis_account(sender, initial_balance)],
        vec![],
        GenesisDposConfig::default(),
        FinalChainRewardsConfig {
            magnolia_period: 0.into(),
            cacti_period: u64::MAX.into(),
            ..Default::default()
        },
    )
    .unwrap();

    let jail_gas = expected_native_contract_tx_gas(&final_chain, period.into(), &jail_tx);
    let jailed_gas = expected_native_contract_tx_gas(&final_chain, period.into(), &jailed_tx);
    let malformed_gas = expected_native_contract_tx_gas(&final_chain, period.into(), &malformed_tx);
    let (_header, receipts) = final_chain
        .finalize_block(pbft, transactions, vec![])
        .unwrap();

    assert_eq!(receipt_fields(&receipts[0]), (1, jail_gas, jail_gas));
    assert_eq!(
        receipt_fields(&receipts[1]),
        (1, jailed_gas, jail_gas + jailed_gas)
    );
    assert_eq!(
        receipt_fields(&receipts[2]),
        (0, malformed_gas, jail_gas + jailed_gas + malformed_gas)
    );
    assert_eq!(
        receipt_fields(&receipts[3]),
        (
            0,
            oog_intrinsic_gas,
            jail_gas + jailed_gas + malformed_gas + oog_intrinsic_gas
        )
    );
    assert!(
        receipts
            .iter()
            .all(|receipt| receipt_logs(receipt).is_empty())
    );
    assert_eq!(final_chain.account(sender).unwrap().unwrap().nonce, 4);
    assert_eq!(
        balance_of(&final_chain, sender),
        initial_balance
            - U256::from(jail_gas + jailed_gas + malformed_gas + oog_intrinsic_gas)
            - jail_value
            - jailed_value
    );
    assert_eq!(
        balance_of(&final_chain, SLASHING_CONTRACT_ADDRESS),
        jail_value + jailed_value
    );
    assert_eq!(
        final_chain
            .account(SLASHING_CONTRACT_ADDRESS)
            .unwrap()
            .unwrap()
            .nonce,
        0
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalize_block_activates_slashing_read_gas_at_magnolia_boundary() {
    let path = temp_db_path("finalize-slashing-read-activation");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let sender = [0x84; 20];
    let signing_key = SigningKey::from_slice(&[0x85; 32]).unwrap();
    let initial_balance = U256::from(1_000_000u64);
    let value_before = U256::from(10u64);
    let value_at = U256::from(20u64);
    let mut read_input = get_jailed_validators_input();
    read_input.push(0xcc);
    let before_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xE5,
        sender,
        receiver: Some(SLASHING_CONTRACT_ADDRESS),
        nonce: 0,
        value: value_before,
        gas_price: U256::one(),
        gas_limit: 100_000,
        data: read_input.clone(),
        rlp: vec![0xc1, 0xe5],
    });
    let at_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xE6,
        sender,
        receiver: Some(SLASHING_CONTRACT_ADDRESS),
        nonce: 1,
        value: value_at,
        gas_price: U256::one(),
        gas_limit: 100_000,
        data: read_input,
        rlp: vec![0xc1, 0xe6],
    });
    let before_pbft = signed_pbft_block(&signing_key, 1, 246);
    write_period_data(
        &storage,
        1,
        &before_pbft,
        std::slice::from_ref(&before_tx.rlp),
    );
    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        200_000.into(),
        0,
        vec![genesis_account(sender, initial_balance)],
        vec![],
        GenesisDposConfig::default(),
        FinalChainRewardsConfig {
            magnolia_period: 2.into(),
            cacti_period: u64::MAX.into(),
            ..Default::default()
        },
    )
    .unwrap();

    let before_intrinsic = intrinsic_gas(&before_tx.data, false).unwrap();
    let (_, before_receipts) = final_chain
        .finalize_block(before_pbft, vec![before_tx], vec![])
        .unwrap();
    assert_eq!(
        receipt_fields(&before_receipts[0]),
        (1, before_intrinsic, before_intrinsic)
    );

    let at_pbft = signed_pbft_block(&signing_key, 2, 247);
    write_period_data(&storage, 2, &at_pbft, std::slice::from_ref(&at_tx.rlp));
    let at_gas = expected_native_contract_tx_gas(&final_chain, 2.into(), &at_tx);
    let (_, at_receipts) = final_chain
        .finalize_block(at_pbft, vec![at_tx], vec![])
        .unwrap();
    assert_eq!(receipt_fields(&at_receipts[0]), (1, at_gas, at_gas));
    assert_eq!(at_gas, before_intrinsic + SLASHING_GET_METHOD_GAS);
    assert_eq!(
        balance_of(&final_chain, SLASHING_CONTRACT_ADDRESS),
        value_before + value_at
    );
    assert_eq!(
        final_chain
            .account(SLASHING_CONTRACT_ADDRESS)
            .unwrap()
            .unwrap()
            .nonce,
        0
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn pre_magnolia_zero_value_slashing_call_does_not_create_account() {
    let path = temp_db_path("pre-magnolia-zero-value-slashing-call");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let sender = [0x87; 20];
    let signing_key = SigningKey::from_slice(&[0x88; 32]).unwrap();
    let pbft = signed_pbft_block(&signing_key, 1, 248);
    let tx = test_transaction(TestTransactionInput {
        hash_byte: 0xE7,
        sender,
        receiver: Some(SLASHING_CONTRACT_ADDRESS),
        nonce: 0,
        value: U256::zero(),
        gas_price: U256::one(),
        gas_limit: 100_000,
        data: get_jailed_validators_input(),
        rlp: vec![0xc1, 0xe7],
    });
    write_period_data(&storage, 1, &pbft, std::slice::from_ref(&tx.rlp));
    let initial_balance = U256::from(1_000_000u64);
    let rewards_config = FinalChainRewardsConfig {
        magnolia_period: 2.into(),
        cacti_period: u64::MAX.into(),
        ..Default::default()
    };
    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        200_000.into(),
        0,
        vec![genesis_account(sender, initial_balance)],
        vec![],
        GenesisDposConfig::default(),
        rewards_config.clone(),
    )
    .unwrap();

    let intrinsic = intrinsic_gas(&tx.data, false).unwrap();
    let (_, receipts) = final_chain.finalize_block(pbft, vec![tx], vec![]).unwrap();
    assert_eq!(receipt_fields(&receipts[0]), (1, intrinsic, intrinsic));
    assert!(
        final_chain
            .account(SLASHING_CONTRACT_ADDRESS)
            .unwrap()
            .is_none()
    );

    drop(final_chain);
    let restart_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        200_000.into(),
        0,
        vec![genesis_account(sender, initial_balance)],
        vec![],
        GenesisDposConfig::default(),
        rewards_config,
    )
    .unwrap();
    assert_eq!(restart_chain.last_block_number().unwrap(), 1);
    assert!(
        restart_chain
            .account(SLASHING_CONTRACT_ADDRESS)
            .unwrap()
            .is_none()
    );

    drop(restart_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn slashing_read_transactions_use_the_frozen_delayed_snapshot() {
    let path = temp_db_path("slashing-read-frozen-delayed-snapshot");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let validator = [0x86; 20];
    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        100_000.into(),
        0,
        vec![],
        vec![],
        GenesisDposConfig::default(),
        FinalChainRewardsConfig {
            magnolia_period: 0.into(),
            ..Default::default()
        },
    )
    .unwrap();
    let frozen = final_chain.dpos_snapshot(0.into()).unwrap();
    let mut current = frozen.clone();
    current.slashing_jail_blocks.insert(validator, 99);
    current.slashing_jailed_validators.push(validator);

    let jail_outcome = final_chain
        .apply_slashing_transaction(
            &mut current,
            None,
            Some(&frozen),
            1.into(),
            SlashingTransaction::GetJailBlock(Ok(validator)),
        )
        .unwrap();
    assert_eq!(jail_outcome.status_code, 1);
    assert_eq!(
        u256_from_big_endian(&jail_outcome.code_retval),
        U256::zero()
    );
    let jailed_outcome = final_chain
        .apply_slashing_transaction(
            &mut current,
            None,
            Some(&frozen),
            1.into(),
            SlashingTransaction::GetJailedValidators,
        )
        .unwrap();
    assert_eq!(jailed_outcome.status_code, 1);
    assert_eq!(
        u256_from_big_endian(&jailed_outcome.code_retval[32..64]),
        U256::zero()
    );
    assert_eq!(
        u256_from_big_endian(&encode_slashing_jail_block(&current, validator)),
        U256::from(99u64)
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}
