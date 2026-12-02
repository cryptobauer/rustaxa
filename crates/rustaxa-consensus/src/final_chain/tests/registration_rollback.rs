use super::*;

#[test]
fn finalize_block_registers_dpos_validator_with_orphan_rows_returns_internal_error() {
    let path = temp_db_path("finalize-dpos-register-validator-orphan-rows");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let period = 1u64;
    let owner = [0x3A; 20];
    let signing_key = SigningKey::from_slice(&[40u8; 32]).unwrap();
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
    let pbft_block = signed_pbft_block(&signing_key, period, 149);
    let final_chain = FinalChain::new(
        storage.clone(),
        200_000.into(),
        0,
        vec![genesis_account(owner, U256::from(1_000_000u64))],
        vec![],
        genesis_dpos_config.clone(),
    )
    .unwrap();
    let mut snapshot = final_chain.dpos_snapshot(0.into()).unwrap();
    snapshot
        .commission_rewards
        .insert(validator, stored_amount_bytes(&[]));
    snapshot
        .delegator_rewards
        .insert(validator, stored_amount_bytes(&[]));
    final_chain
        .insert_dpos_snapshot(0.into(), snapshot)
        .unwrap();

    let tx = test_transaction(TestTransactionInput {
        hash_byte: 0xCC,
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
            "orphan rows",
            "endpoint",
        ),
        rlp: vec![0xc1, 0xcc],
    });
    write_period_data(&storage, period, &pbft_block, std::slice::from_ref(&tx.rlp));
    let err = final_chain
        .finalize_block(pbft_block, vec![tx], vec![])
        .unwrap_err();
    assert!(err.to_string().contains("orphan rows found"));

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalize_block_registers_dpos_validator_failed_registration_then_transfer_reflects_value_rollback_on_restart()
 {
    let path = temp_db_path("finalize-dpos-register-validator-failed-registration-transfer");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let period = 1u64;
    let sender = [0x3B; 20];
    let recipient = [0x3C; 20];
    let gas_price = U256::from(2u64);
    let initial_sender_balance = U256::from(400_000u64);
    let failed_value = U256::from(5_000u64);
    let failed_signing_key = SigningKey::from_slice(&[41u8; 32]).unwrap();
    let successful_signing_key = SigningKey::from_slice(&[42u8; 32]).unwrap();
    let failed_validator = address_from_signing_key(&successful_signing_key).into();
    let failed_proof =
        register_validator_proof(&successful_signing_key, failed_validator, Some(30));
    let pbft_block = signed_pbft_block(&failed_signing_key, period, 150);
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
    let failed_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xCD,
        sender,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 0,
        value: failed_value,
        gas_price,
        gas_limit: 150_000,
        data: register_validator_input(
            failed_validator,
            &failed_proof,
            [0xA5; 32],
            10,
            "failed registration",
            "endpoint",
        ),
        rlp: vec![0xc1, 0xcd],
    });
    let transfer_probe = test_transaction(TestTransactionInput {
        hash_byte: 0xCE,
        sender,
        receiver: Some(recipient),
        nonce: 1,
        value: U256::zero(),
        gas_price,
        gas_limit: 50_000,
        data: vec![],
        rlp: vec![0xc1, 0xce],
    });
    let failed_tx_gas =
        intrinsic_gas(&failed_tx.data, false).unwrap() + DPOS_REGISTER_VALIDATOR_GAS;
    let transfer_tx_gas = intrinsic_gas(&transfer_probe.data, false).unwrap();
    let total_gas_cost = U256::from(failed_tx_gas + transfer_tx_gas) * gas_price;
    let transfer_value = initial_sender_balance
        .checked_sub(total_gas_cost)
        .and_then(|balance| balance.checked_sub(U256::one()))
        .expect("test sender balance must cover gas and continuation");
    assert!(transfer_value > failed_value);
    let transfer_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xCE,
        sender,
        receiver: Some(recipient),
        nonce: 1,
        value: transfer_value,
        gas_price,
        gas_limit: 50_000,
        data: vec![],
        rlp: vec![0xc1, 0xce],
    });
    let final_chain = FinalChain::new(
        storage.clone(),
        300_000.into(),
        0,
        vec![genesis_account(sender, initial_sender_balance)],
        vec![],
        genesis_dpos_config,
    )
    .unwrap();
    write_period_data(
        &storage,
        period,
        &pbft_block,
        &[failed_tx.rlp.clone(), transfer_tx.rlp.clone()],
    );
    let (_header_rlp, receipts) = final_chain
        .finalize_block(
            pbft_block,
            vec![failed_tx.clone(), transfer_tx.clone()],
            vec![],
        )
        .unwrap();
    assert_eq!(receipts.len(), 2);
    assert_eq!(
        receipt_fields(&receipts[0]),
        (0, failed_tx_gas, failed_tx_gas)
    );
    assert_eq!(
        receipt_fields(&receipts[1]),
        (1, transfer_tx_gas, failed_tx_gas + transfer_tx_gas)
    );

    let expected_sender_balance = initial_sender_balance - total_gas_cost - transfer_value;
    assert_eq!(balance_of(&final_chain, sender), expected_sender_balance);
    assert_eq!(expected_sender_balance, U256::one());
    assert_eq!(balance_of(&final_chain, recipient), transfer_value);
    assert_eq!(
        balance_of(&final_chain, DPOS_CONTRACT_ADDRESS),
        U256::zero()
    );
    assert_eq!(final_chain.account(sender).unwrap().unwrap().nonce, 2);
    assert!(
        final_chain
            .dpos_snapshot(period.into())
            .unwrap()
            .total_stakes
            .is_empty()
    );
    assert_eq!(
        final_chain
            .transaction_receipt_rlp(period.into(), 0.into())
            .unwrap()
            .expect("missing failed registration receipt"),
        receipts[0].clone()
    );
    assert_eq!(
        final_chain
            .transaction_receipt_rlp(period.into(), 1.into())
            .unwrap()
            .expect("missing transfer receipt"),
        receipts[1].clone()
    );
    let header_rlp = final_chain
        .block_header(period.into())
        .unwrap()
        .expect("missing finalized header");
    let header = Rlp::new(&header_rlp);
    assert_eq!(
        header.val_at::<u64>(9).unwrap(),
        failed_tx_gas + transfer_tx_gas
    );

    let header_before_restart = final_chain.block_header(period.into()).unwrap().unwrap();
    drop(final_chain);
    drop(storage);

    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let restart_chain = FinalChain::new(
        storage.clone(),
        300_000.into(),
        0,
        vec![genesis_account(sender, initial_sender_balance)],
        vec![],
        GenesisDposConfig {
            eligibility_balance_threshold: DposTokenAmount::from(U256::from(1_000u64)),
            vote_eligibility_balance_step: DposTokenAmount::from(U256::from(1_000u64)),
            validator_maximum_stake: DposTokenAmount::from(U256::from(30_000u64)),
            minimum_deposit: DposTokenAmount::zero(),
            commission_change_delta: 0,
            commission_change_frequency: 0,
            delegation_delay: 0,
            dag_vdf_sortition_total_vote_count_until_period: 0.into(),
        },
    )
    .unwrap();
    assert_eq!(
        restart_chain.block_header(period.into()).unwrap().unwrap(),
        header_before_restart
    );
    assert_eq!(
        restart_chain
            .transaction_receipt_rlp(period.into(), 0.into())
            .unwrap()
            .expect("missing failed registration receipt after restart"),
        receipts[0].clone()
    );
    assert_eq!(
        restart_chain
            .transaction_receipt_rlp(period.into(), 1.into())
            .unwrap()
            .expect("missing transfer receipt after restart"),
        receipts[1].clone()
    );
    assert_eq!(restart_chain.account(sender).unwrap().unwrap().nonce, 2);
    assert_eq!(balance_of(&restart_chain, sender), U256::one());
    assert_eq!(balance_of(&restart_chain, recipient), transfer_value);
    assert!(
        restart_chain
            .dpos_snapshot(period.into())
            .unwrap()
            .total_stakes
            .is_empty()
    );

    drop(restart_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}
