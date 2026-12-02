use super::*;

#[test]
fn finalize_block_max_value_affordability_failure_consumes_full_gas_without_overflow() {
    let path = temp_db_path("finalize-slashing-max-value-affordability");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let submitter = [0x75; 20];
    let period = 1u64;
    let block_signing_key = SigningKey::from_slice(&[0x76; 32]).unwrap();
    let pbft = signed_pbft_block(&block_signing_key, period, 246);
    let gas_price = U256::from(2u64);
    let gas_limit = 100_000u64;
    let transaction = test_transaction(TestTransactionInput {
        hash_byte: 0xD7,
        sender: submitter,
        receiver: Some(SLASHING_CONTRACT_ADDRESS),
        nonce: 0,
        value: U256::MAX,
        gas_price,
        gas_limit,
        data: SLASHING_COMMIT_DOUBLE_VOTING_PROOF_SELECTOR.to_vec(),
        rlp: vec![0xc1, 0xd7],
    });
    write_period_data(
        &storage,
        period,
        &pbft,
        std::slice::from_ref(&transaction.rlp),
    );
    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        300_000.into(),
        0,
        vec![genesis_account(submitter, U256::MAX)],
        vec![],
        GenesisDposConfig::default(),
        FinalChainRewardsConfig {
            magnolia_period: 1.into(),
            cacti_period: 1.into(),
            ..Default::default()
        },
    )
    .unwrap();
    let full_gas_cost = U256::from(gas_limit).checked_mul(gas_price).unwrap();

    let (_header_rlp, receipts) = final_chain
        .finalize_block(pbft, vec![transaction], vec![])
        .unwrap();

    assert_eq!(receipts.len(), 1);
    assert_eq!(receipt_fields(&receipts[0]), (0, gas_limit, gas_limit));
    let submitter_account = final_chain.account(submitter).unwrap().unwrap();
    assert_eq!(submitter_account.nonce, 1);
    assert_eq!(
        *submitter_account.balance.as_u256(),
        U256::MAX - full_gas_cost
    );
    assert!(
        final_chain
            .account(SLASHING_CONTRACT_ADDRESS)
            .unwrap()
            .is_none()
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalize_block_supports_dpos_action_insufficient_gas_advances_nonce() {
    let path = temp_db_path("finalize-dpos-action-insufficient-gas");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let period = 1u64;
    let sender = [0xB0; 20];
    let validator = [0xB1; 20];
    let signing_key = SigningKey::from_slice(&[29u8; 32]).unwrap();
    let pbft = signed_pbft_block(&signing_key, period, 223);
    let mut action_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xB3,
        sender,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 0,
        value: U256::zero(),
        gas_price: U256::from(2u64),
        gas_limit: 100_000,
        data: set_validator_info_input(validator, "bad action", "insufficient gas"),
        rlp: vec![0xc1, 0xB3],
    });
    let tx_intrinsic_gas = intrinsic_gas(&action_tx.data, false).unwrap();
    let action_insufficient_tx_gas_limit = tx_intrinsic_gas;
    action_tx.gas_limit = action_insufficient_tx_gas_limit.into();

    write_period_data(
        &storage,
        period,
        &pbft,
        std::slice::from_ref(&action_tx.rlp),
    );
    let final_chain = FinalChain::new(
        storage.clone(),
        100_000.into(),
        0,
        vec![genesis_account(sender, U256::from(1_000_000u64))],
        vec![],
        GenesisDposConfig::default(),
    )
    .unwrap();

    let required_gas = expected_native_contract_tx_gas(&final_chain, period.into(), &action_tx);
    let (_header_rlp, receipts) = final_chain
        .finalize_block(pbft, vec![action_tx], vec![])
        .unwrap();
    assert!(required_gas > action_insufficient_tx_gas_limit);

    assert_eq!(
        receipt_fields(&receipts[0]),
        (
            0,
            action_insufficient_tx_gas_limit,
            action_insufficient_tx_gas_limit
        )
    );
    let sender_account = final_chain.account(sender).unwrap().unwrap();
    assert_eq!(sender_account.nonce, 1);
    assert_eq!(
        *sender_account.balance.as_u256(),
        U256::from(1_000_000u64) - U256::from(action_insufficient_tx_gas_limit * 2u64)
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn gas_used_from_fee_returns_typed_gas_and_preserves_errors() {
    assert_eq!(
        gas_used_from_fee(U256::from(21), U256::from(3)).unwrap(),
        FinalChainGas::new(7)
    );
    assert_eq!(
        gas_used_from_fee(U256::zero(), U256::zero()).unwrap(),
        FinalChainGas::ZERO
    );
    assert!(gas_used_from_fee(U256::one(), U256::zero()).is_err());
    assert!(gas_used_from_fee(U256::from(5), U256::from(2)).is_err());
}

#[test]
fn finalize_block_failed_transfer_charges_affordable_gas_without_nonce_or_receiver_change() {
    let path = temp_db_path("finalize-failed-transfer");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let period = 1u64;
    let sender = [0x33; 20];
    let receiver = [0x44; 20];
    let signing_key = SigningKey::from_slice(&[8u8; 32]).unwrap();
    let beneficiary: [u8; 20] = address_from_signing_key(&signing_key).into();
    let pbft_block = signed_pbft_block(&signing_key, period, 88);
    let transaction_rlp = vec![0xc1, 0x81];
    let transaction = test_transaction(TestTransactionInput {
        hash_byte: 0xB2,
        sender,
        receiver: Some(receiver),
        nonce: 0,
        value: U256::from(1u64),
        gas_price: U256::from(10u64),
        gas_limit: 30_000,
        data: vec![],
        rlp: transaction_rlp.clone(),
    });
    write_period_data(
        &storage,
        period,
        &pbft_block,
        std::slice::from_ref(&transaction_rlp),
    );
    // This fixture asserts the historical pre-Cornus no-nonce-advance rule;
    // keep the hardfork boundary explicit instead of inheriting the current
    // network default.
    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        100_000.into(),
        0,
        vec![genesis_account(sender, U256::from(100_001u64))],
        vec![],
        GenesisDposConfig::default(),
        FinalChainRewardsConfig {
            cornus_period: 2.into(),
            ..Default::default()
        },
    )
    .unwrap();

    let (_header_rlp, receipts) = final_chain
        .finalize_block(pbft_block, vec![transaction], vec![])
        .unwrap();

    assert_eq!(receipt_fields(&receipts[0]), (0, 10_000, 10_000));
    assert_eq!(final_chain.account(sender).unwrap().unwrap().nonce, 0);
    assert_eq!(balance_of(&final_chain, sender), U256::from(1u64));
    assert!(final_chain.account(receiver).unwrap().is_none());
    assert_eq!(balance_of(&final_chain, beneficiary), U256::zero());

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalize_block_low_nonce_consumes_full_gas_limit() {
    let path = temp_db_path("finalize-low-nonce");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let period = 1u64;
    let sender = [0x55; 20];
    let receiver = [0x66; 20];
    let signing_key = SigningKey::from_slice(&[9u8; 32]).unwrap();
    let beneficiary: [u8; 20] = address_from_signing_key(&signing_key).into();
    let pbft_block = signed_pbft_block(&signing_key, period, 99);
    let transaction_rlp = vec![0xc1, 0x82];
    let transaction = test_transaction(TestTransactionInput {
        hash_byte: 0xC3,
        sender,
        receiver: Some(receiver),
        nonce: 2,
        value: U256::from(1u64),
        gas_price: U256::from(3u64),
        gas_limit: 30_000,
        data: vec![],
        rlp: transaction_rlp.clone(),
    });
    write_period_data(
        &storage,
        period,
        &pbft_block,
        std::slice::from_ref(&transaction_rlp),
    );
    let final_chain = new_final_chain(
        storage.clone(),
        100_000,
        0,
        vec![GenesisAccount {
            address: sender,
            balance: rustaxa_types::FinalChainAccountBalance::new_account(U256::from(200_000u64)),
        }],
        vec![],
    );
    final_chain
        .account_snapshots
        .lock()
        .unwrap()
        .last_entry()
        .unwrap()
        .get_mut()
        .get_mut(&sender)
        .unwrap()
        .nonce = 3.into();

    let (_header_rlp, receipts) = final_chain
        .finalize_block(pbft_block, vec![transaction], vec![])
        .unwrap();

    assert_eq!(receipt_fields(&receipts[0]), (0, 30_000, 30_000));
    assert_eq!(final_chain.account(sender).unwrap().unwrap().nonce, 3);
    assert_eq!(balance_of(&final_chain, sender), U256::from(110_000u64));
    assert!(final_chain.account(receiver).unwrap().is_none());
    assert_eq!(balance_of(&final_chain, beneficiary), U256::zero());

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalize_block_underfunded_gas_cap_preserves_cornus_nonce_rules() {
    let path = temp_db_path("finalize-underfunded-gas-cap-cornus");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let period = 1u64;
    let signing_key = SigningKey::from_slice(&[0xA1; 32]).unwrap();
    let pbft_block = signed_pbft_block(&signing_key, period, 121);
    let receiver = [0xA4; 20];
    let equal_sender = [0xA2; 20];
    let skipped_sender = [0xA3; 20];
    let low_sender = [0xA5; 20];
    let overflow_sender = [0xA9; 20];
    let gas_price = U256::one();
    let gas_limit = 30_000;
    let equal_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xE1,
        sender: equal_sender,
        receiver: Some(receiver),
        nonce: 0,
        value: U256::from(50u64),
        gas_price,
        gas_limit,
        data: vec![],
        rlp: vec![0xc1, 0xe1],
    });
    let skipped_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xE2,
        sender: skipped_sender,
        receiver: Some(receiver),
        nonce: 2,
        value: U256::from(50u64),
        gas_price,
        gas_limit,
        data: vec![],
        rlp: vec![0xc1, 0xe2],
    });
    let low_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xE3,
        sender: low_sender,
        receiver: Some(receiver),
        nonce: 0,
        value: U256::from(50u64),
        gas_price,
        gas_limit,
        data: vec![],
        rlp: vec![0xc1, 0xe3],
    });
    let overflow_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xE5,
        sender: overflow_sender,
        receiver: Some(receiver),
        nonce: 0,
        value: U256::from(50u64),
        gas_price: U256::MAX,
        gas_limit: 2,
        data: vec![],
        rlp: vec![0xc1, 0xe5],
    });
    write_period_data(
        &storage,
        period,
        &pbft_block,
        &[
            equal_tx.rlp.clone(),
            skipped_tx.rlp.clone(),
            low_tx.rlp.clone(),
            overflow_tx.rlp.clone(),
        ],
    );
    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        100_000.into(),
        0,
        vec![
            genesis_account(equal_sender, U256::from(100u64)),
            genesis_account(skipped_sender, U256::from(100u64)),
            genesis_account(low_sender, U256::from(100u64)),
            genesis_account(overflow_sender, U256::MAX),
        ],
        vec![],
        GenesisDposConfig::default(),
        FinalChainRewardsConfig {
            cornus_period: 1.into(),
            ..Default::default()
        },
    )
    .unwrap();
    final_chain
        .account_snapshots
        .lock()
        .unwrap()
        .last_entry()
        .unwrap()
        .get_mut()
        .get_mut(&low_sender)
        .unwrap()
        .nonce = 1.into();

    let (_header_rlp, receipts) = final_chain
        .finalize_block(
            pbft_block,
            vec![equal_tx, skipped_tx, low_tx, overflow_tx],
            vec![],
        )
        .unwrap();

    assert_eq!(receipts.len(), 4);
    assert_eq!(receipt_fields(&receipts[0]), (0, 100, 100));
    assert_eq!(receipt_fields(&receipts[1]), (0, 100, 200));
    assert_eq!(receipt_fields(&receipts[2]), (0, 100, 300));
    assert_eq!(receipt_fields(&receipts[3]), (0, 1, 301));
    assert_eq!(final_chain.account(equal_sender).unwrap().unwrap().nonce, 1);
    assert_eq!(
        final_chain.account(skipped_sender).unwrap().unwrap().nonce,
        3
    );
    assert_eq!(final_chain.account(low_sender).unwrap().unwrap().nonce, 1);
    assert_eq!(balance_of(&final_chain, equal_sender), U256::zero());
    assert_eq!(balance_of(&final_chain, skipped_sender), U256::zero());
    assert_eq!(balance_of(&final_chain, low_sender), U256::zero());
    assert_eq!(
        final_chain.account(overflow_sender).unwrap().unwrap().nonce,
        1
    );
    assert_eq!(balance_of(&final_chain, overflow_sender), U256::zero());
    assert!(final_chain.account(receiver).unwrap().is_none());

    drop(final_chain);
    drop(storage);
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let restarted = FinalChain::new_with_rewards_config(
        storage.clone(),
        100_000.into(),
        0,
        vec![],
        vec![],
        GenesisDposConfig::default(),
        FinalChainRewardsConfig {
            cornus_period: 1.into(),
            magnolia_period: 1.into(),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(restarted.account(equal_sender).unwrap().unwrap().nonce, 1);
    assert_eq!(restarted.account(skipped_sender).unwrap().unwrap().nonce, 3);
    assert_eq!(restarted.account(low_sender).unwrap().unwrap().nonce, 1);
    assert_eq!(
        restarted.account(overflow_sender).unwrap().unwrap().nonce,
        1
    );
    assert_eq!(balance_of(&restarted, receiver), U256::zero());

    drop(restarted);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalize_block_advances_max_u256_nonce_without_overflow_and_restarts() {
    let path = temp_db_path("finalize-max-u256-nonce");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let period = 1u64;
    let signing_key = SigningKey::from_slice(&[0xB1; 32]).unwrap();
    let pbft_block = signed_pbft_block(&signing_key, period, 122);
    let sender = [0xB2; 20];
    let receiver = [0xB3; 20];
    let max_u256_nonce = FinalChainNonce::from_bytes(&[0xff; 32]).unwrap();
    let transaction = FinalizationTransaction {
        hash: [0xE7; 32],
        sender,
        receiver: Some(receiver),
        nonce: max_u256_nonce.clone(),
        value: U256::one().into(),
        gas_price: U256::one().into(),
        gas_limit: 21_000.into(),
        data: Vec::new(),
        rlp: vec![0xc1, 0xe7],
    };
    write_period_data(
        &storage,
        period,
        &pbft_block,
        std::slice::from_ref(&transaction.rlp),
    );
    let rewards = FinalChainRewardsConfig {
        cornus_period: 0.into(),
        ..Default::default()
    };
    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        200_000.into(),
        0,
        vec![genesis_account(sender, U256::from(100_000u64))],
        vec![],
        GenesisDposConfig::default(),
        rewards.clone(),
    )
    .unwrap();
    final_chain
        .account_snapshots
        .lock()
        .unwrap()
        .last_entry()
        .unwrap()
        .get_mut()
        .get_mut(&sender)
        .unwrap()
        .nonce = max_u256_nonce;

    let (_header_rlp, receipts) = final_chain
        .finalize_block(pbft_block, vec![transaction], vec![])
        .unwrap();
    assert_eq!(receipt_fields(&receipts[0]), (1, 21_000, 21_000));
    let expected =
        FinalChainNonce::from_bytes(&[0x01; 1].into_iter().chain([0u8; 32]).collect::<Vec<_>>())
            .unwrap();
    assert_eq!(
        final_chain.account(sender).unwrap().unwrap().nonce,
        expected
    );

    drop(final_chain);
    let restarted = FinalChain::new_with_rewards_config(
        storage.clone(),
        200_000.into(),
        0,
        vec![genesis_account(sender, U256::from(100_000u64))],
        vec![],
        GenesisDposConfig::default(),
        rewards,
    )
    .unwrap();
    assert_eq!(restarted.account(sender).unwrap().unwrap().nonce, expected);
    drop(restarted);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}
