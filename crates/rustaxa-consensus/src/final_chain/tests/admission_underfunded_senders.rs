use super::*;

#[test]
fn finalize_block_underfunded_gas_cap_does_not_advance_nonce_before_cornus() {
    let path = temp_db_path("finalize-underfunded-gas-cap-pre-cornus");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let period = 1u64;
    let sender = [0xA6; 20];
    let receiver = [0xA7; 20];
    let signing_key = SigningKey::from_slice(&[0xA8; 32]).unwrap();
    let pbft_block = signed_pbft_block(&signing_key, period, 122);
    let transaction = test_transaction(TestTransactionInput {
        hash_byte: 0xE4,
        sender,
        receiver: Some(receiver),
        nonce: 0,
        value: U256::from(50u64),
        gas_price: U256::one(),
        gas_limit: 30_000,
        data: vec![],
        rlp: vec![0xc1, 0xe4],
    });
    write_period_data(
        &storage,
        period,
        &pbft_block,
        std::slice::from_ref(&transaction.rlp),
    );
    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        100_000.into(),
        0,
        vec![genesis_account(sender, U256::from(100u64))],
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
    assert_eq!(receipt_fields(&receipts[0]), (0, 100, 100));
    assert_eq!(final_chain.account(sender).unwrap().unwrap().nonce, 0);
    assert_eq!(balance_of(&final_chain, sender), U256::zero());
    assert!(final_chain.account(receiver).unwrap().is_none());

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalize_block_underfunded_absent_sender_obeys_eip161_and_cornus() {
    let path = temp_db_path("finalize-underfunded-absent-sender");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let sender = [0xAE; 20];
    let receiver = [0xAF; 20];
    let signing_key = SigningKey::from_slice(&[0xB0; 32]).unwrap();
    let period_one = 1u64;
    let period_two = 2u64;
    let pbft_one = signed_pbft_block(&signing_key, period_one, 124);
    let pbft_two = signed_pbft_block(&signing_key, period_two, 125);
    let tx_one = test_transaction(TestTransactionInput {
        hash_byte: 0xE8,
        sender,
        receiver: Some(receiver),
        nonce: 0,
        value: U256::zero(),
        gas_price: U256::one(),
        gas_limit: 30_000,
        data: vec![],
        rlp: vec![0xc1, 0xe8],
    });
    let tx_two = test_transaction(TestTransactionInput {
        hash_byte: 0xE9,
        sender,
        receiver: Some(receiver),
        nonce: 0,
        value: U256::zero(),
        gas_price: U256::one(),
        gas_limit: 30_000,
        data: vec![],
        rlp: vec![0xc1, 0xe9],
    });
    write_period_data(
        &storage,
        period_one,
        &pbft_one,
        std::slice::from_ref(&tx_one.rlp),
    );
    write_period_data(
        &storage,
        period_two,
        &pbft_two,
        std::slice::from_ref(&tx_two.rlp),
    );
    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        100_000.into(),
        0,
        vec![],
        vec![],
        GenesisDposConfig::default(),
        FinalChainRewardsConfig {
            cornus_period: period_two.into(),
            ..Default::default()
        },
    )
    .unwrap();

    let (_header_one, receipts_one) = final_chain
        .finalize_block(pbft_one, vec![tx_one], vec![])
        .unwrap();
    assert_eq!(receipt_fields(&receipts_one[0]), (0, 0, 0));
    assert!(final_chain.account(sender).unwrap().is_none());

    let (_header_two, receipts_two) = final_chain
        .finalize_block(pbft_two, vec![tx_two], vec![])
        .unwrap();
    assert_eq!(receipt_fields(&receipts_two[0]), (0, 0, 0));
    assert_eq!(final_chain.account(sender).unwrap().unwrap().nonce, 1);
    assert_eq!(balance_of(&final_chain, sender), U256::zero());
    assert!(final_chain.account(receiver).unwrap().is_none());

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}
