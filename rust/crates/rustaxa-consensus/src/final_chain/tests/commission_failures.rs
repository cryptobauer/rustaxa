use super::*;

#[test]
fn finalize_block_fails_claim_commission_missing_validator_status_zero_and_continues_same_sender() {
    let path = temp_db_path("finalize-dpos-claim-commission-missing-validator-continues");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let sender = [0xC5; 20];
    let recipient = [0xC6; 20];
    let validator = [0xC7; 20];
    let signing_key = SigningKey::from_slice(&[57u8; 32]).unwrap();
    let first_period = 1u64;
    let second_period = 2u64;
    let first_pbft = signed_pbft_block(&signing_key, first_period, 261);
    write_period_data(&storage, first_period, &first_pbft, &[]);
    let rewards_config = FinalChainRewardsConfig {
        magnolia_period: 0.into(),
        aspen_part_one_period: u64::MAX.into(),
        rewards_distribution_frequency: vec![(0.into(), 1)],
        ..Default::default()
    };
    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        100_000.into(),
        0,
        vec![genesis_account(sender, U256::from(1_000_000u64))],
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
        rewards_config,
    )
    .unwrap();

    final_chain
        .finalize_block(first_pbft, vec![], vec![])
        .unwrap();

    let second_pbft = signed_pbft_block(&signing_key, second_period, 262);
    let failed_claim_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xD1,
        sender,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 0,
        value: U256::zero(),
        gas_price: U256::from(1u64),
        gas_limit: 100_000,
        data: claim_commission_rewards_input(validator),
        rlp: vec![0xc1, 0xD1],
    });
    let transfer_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xD2,
        sender,
        receiver: Some(recipient),
        nonce: 1,
        value: U256::from(5_000u64),
        gas_price: U256::from(1u64),
        gas_limit: 50_000,
        data: vec![],
        rlp: vec![0xc1, 0xD2],
    });
    let failed_claim_gas =
        expected_native_contract_tx_gas(&final_chain, second_period.into(), &failed_claim_tx);
    let transfer_gas = intrinsic_gas(&transfer_tx.data, false).unwrap();
    write_period_data(
        &storage,
        second_period,
        &second_pbft,
        &[failed_claim_tx.rlp.clone(), transfer_tx.rlp.clone()],
    );

    let mut snapshot_before = final_chain.dpos_snapshot(first_period.into()).unwrap();
    snapshot_before
        .reward_reference_graph
        .next_block(second_period)
        .unwrap();
    let sender_balance_before = balance_of(&final_chain, sender);
    let dpos_contract_balance_before = balance_of(&final_chain, DPOS_CONTRACT_ADDRESS);
    let (_header_rlp, receipts) = final_chain
        .finalize_block(
            second_pbft,
            vec![failed_claim_tx.clone(), transfer_tx.clone()],
            vec![],
        )
        .unwrap();
    assert_eq!(receipts.len(), 2);
    assert_eq!(
        receipt_fields(&receipts[0]),
        (0, failed_claim_gas, failed_claim_gas)
    );
    assert_eq!(
        receipt_fields(&receipts[1]),
        (1, transfer_gas, failed_claim_gas + transfer_gas)
    );
    assert!(receipt_logs(&receipts[0]).is_empty());
    assert!(receipt_logs(&receipts[1]).is_empty());
    assert_eq!(
        snapshot_before,
        final_chain.dpos_snapshot(second_period.into()).unwrap()
    );
    let sender_account = final_chain.account(sender).unwrap().unwrap();
    assert_eq!(sender_account.nonce, 2);
    assert_eq!(
        *sender_account.balance.as_u256(),
        sender_balance_before - U256::from(failed_claim_gas + transfer_gas) - U256::from(5_000u64)
    );
    assert_eq!(
        balance_of(&final_chain, DPOS_CONTRACT_ADDRESS),
        dpos_contract_balance_before
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalize_block_fails_malformed_claim_commission_calldata_with_fixed_gas_and_continues() {
    let path = temp_db_path("finalize-dpos-claim-commission-malformed-calldata");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let sender = [0xC8; 20];
    let recipient = [0xC9; 20];
    let signing_key = SigningKey::from_slice(&[58u8; 32]).unwrap();
    let first_period = 1u64;
    let second_period = 2u64;
    let first_pbft = signed_pbft_block(&signing_key, first_period, 263);
    write_period_data(&storage, first_period, &first_pbft, &[]);
    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        100_000.into(),
        0,
        vec![genesis_account(sender, U256::from(1_000_000u64))],
        vec![],
        GenesisDposConfig::default(),
        FinalChainRewardsConfig {
            magnolia_period: 0.into(),
            aspen_part_one_period: u64::MAX.into(),
            rewards_distribution_frequency: vec![(0.into(), 1)],
            ..Default::default()
        },
    )
    .unwrap();
    final_chain
        .finalize_block(first_pbft, vec![], vec![])
        .unwrap();

    let second_pbft = signed_pbft_block(&signing_key, second_period, 264);
    let malformed_claim_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xD3,
        sender,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 0,
        value: U256::zero(),
        gas_price: U256::one(),
        gas_limit: 100_000,
        data: DPOS_CLAIM_COMMISSION_REWARDS_SELECTOR.to_vec(),
        rlp: vec![0xc1, 0xD3],
    });
    let transfer_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xD4,
        sender,
        receiver: Some(recipient),
        nonce: 1,
        value: U256::from(5_000u64),
        gas_price: U256::one(),
        gas_limit: 50_000,
        data: vec![],
        rlp: vec![0xc1, 0xD4],
    });
    let malformed_claim_gas =
        expected_native_contract_tx_gas(&final_chain, second_period.into(), &malformed_claim_tx);
    assert_eq!(
        malformed_claim_gas,
        intrinsic_gas(&malformed_claim_tx.data, false).unwrap() + DPOS_CLAIM_COMMISSION_REWARDS_GAS
    );
    let transfer_gas = intrinsic_gas(&transfer_tx.data, false).unwrap();
    write_period_data(
        &storage,
        second_period,
        &second_pbft,
        &[malformed_claim_tx.rlp.clone(), transfer_tx.rlp.clone()],
    );

    let mut snapshot_before = final_chain.dpos_snapshot(first_period.into()).unwrap();
    snapshot_before
        .reward_reference_graph
        .next_block(second_period)
        .unwrap();
    let sender_balance_before = balance_of(&final_chain, sender);
    let dpos_contract_balance_before = balance_of(&final_chain, DPOS_CONTRACT_ADDRESS);
    let (_header_rlp, receipts) = final_chain
        .finalize_block(
            second_pbft,
            vec![malformed_claim_tx.clone(), transfer_tx.clone()],
            vec![],
        )
        .unwrap();

    assert_eq!(receipts.len(), 2);
    assert_eq!(
        receipt_fields(&receipts[0]),
        (0, malformed_claim_gas, malformed_claim_gas)
    );
    assert_eq!(
        receipt_fields(&receipts[1]),
        (1, transfer_gas, malformed_claim_gas + transfer_gas)
    );
    assert!(receipt_logs(&receipts[0]).is_empty());
    assert!(receipt_logs(&receipts[1]).is_empty());
    assert_eq!(
        snapshot_before,
        final_chain.dpos_snapshot(second_period.into()).unwrap()
    );
    let sender_account = final_chain.account(sender).unwrap().unwrap();
    assert_eq!(sender_account.nonce, 2);
    assert_eq!(
        *sender_account.balance.as_u256(),
        sender_balance_before
            - U256::from(malformed_claim_gas + transfer_gas)
            - U256::from(5_000u64)
    );
    assert_eq!(
        balance_of(&final_chain, DPOS_CONTRACT_ADDRESS),
        dpos_contract_balance_before
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn apply_dpos_commission_update_rejects_orphan_metadata_rows() {
    let path = temp_db_path("finalize-dpos-commission-orphan-rows");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let owner = [0xD6; 20];
    let validator = [0xD7; 20];
    let final_chain = FinalChain::new(
        storage.clone(),
        100_000.into(),
        0,
        vec![genesis_account(owner, U256::from(1_000_000u64))],
        vec![genesis_validator_with_metadata(
            validator,
            U256::from(10_000u64),
            owner,
            1_000,
            "validator",
            "endpoint",
        )],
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

    let mut snapshot = final_chain.dpos_snapshot(0.into()).unwrap();
    snapshot.total_stakes.remove(&validator);

    let error = final_chain
        .apply_dpos_commission_update(&mut snapshot, owner, validator, 1_200u16, 1.into())
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("DPoS validator snapshot inconsistency: orphan rows found without stake row")
    );
    assert_eq!(
        snapshot
            .validator_metadata
            .get(&validator)
            .unwrap()
            .commission,
        1_000
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn apply_dpos_commission_update_validation_and_timestamp_precedes_orphan_and_limits() {
    let path = temp_db_path("finalize-dpos-commission-validation-order");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let owner = [0xB1; 20];
    let wrong_owner = [0xB2; 20];
    let validator = [0xB3; 20];
    let final_chain = FinalChain::new(
        storage.clone(),
        100_000.into(),
        0,
        vec![genesis_account(owner, U256::from(1_000_000u64))],
        vec![genesis_validator_with_metadata(
            validator,
            U256::from(10_000u64),
            owner,
            1_000,
            "validator",
            "endpoint",
        )],
        GenesisDposConfig {
            eligibility_balance_threshold: DposTokenAmount::from(U256::from(1_000u64)),
            vote_eligibility_balance_step: DposTokenAmount::from(U256::from(1_000u64)),
            validator_maximum_stake: DposTokenAmount::from(U256::from(30_000u64)),
            minimum_deposit: DposTokenAmount::zero(),
            commission_change_delta: 500,
            commission_change_frequency: 1,
            delegation_delay: 0,
            dag_vdf_sortition_total_vote_count_until_period: 0.into(),
        },
    )
    .unwrap();

    let mut snapshot = final_chain.dpos_snapshot(0.into()).unwrap();
    snapshot.total_stakes.remove(&validator);

    let outcome = final_chain
        .apply_dpos_commission_update(
            &mut snapshot,
            wrong_owner,
            validator,
            DPOS_MAX_COMMISSION + 1,
            5.into(),
        )
        .unwrap();
    assert_eq!(outcome.status_code, 0);
    assert_eq!(
        snapshot
            .validator_metadata
            .get(&validator)
            .unwrap()
            .commission,
        1_000
    );

    let outcome = final_chain
        .apply_dpos_commission_update(
            &mut snapshot,
            owner,
            validator,
            DPOS_MAX_COMMISSION + 1,
            5.into(),
        )
        .unwrap();
    assert_eq!(outcome.status_code, 0);

    let orphan_error = final_chain
        .apply_dpos_commission_update(&mut snapshot, owner, validator, 1_500u16, 5.into())
        .unwrap_err();
    assert!(
        orphan_error
            .to_string()
            .contains("DPoS validator snapshot inconsistency: orphan rows found without stake row")
    );
    assert_eq!(
        snapshot
            .validator_metadata
            .get(&validator)
            .unwrap()
            .commission,
        1_000
    );

    snapshot
        .validator_metadata
        .get_mut(&validator)
        .unwrap()
        .last_commission_change = 10;
    let max_after_orphan = final_chain
        .apply_dpos_commission_update(
            &mut snapshot,
            owner,
            validator,
            DPOS_MAX_COMMISSION + 1,
            5.into(),
        )
        .unwrap();
    assert_eq!(max_after_orphan.status_code, 0);
    assert_eq!(
        snapshot
            .validator_metadata
            .get(&validator)
            .unwrap()
            .commission,
        1_000
    );
    assert_eq!(
        snapshot
            .validator_metadata
            .get(&validator)
            .unwrap()
            .last_commission_change,
        10
    );

    snapshot
        .total_stakes
        .insert(validator, stored_amount(U256::from(10_000u64)));
    snapshot
        .validator_metadata
        .get_mut(&validator)
        .unwrap()
        .last_commission_change = 10;
    let future_error = final_chain
        .apply_dpos_commission_update(&mut snapshot, owner, validator, 1_500u16, 5.into())
        .unwrap_err();
    assert!(future_error.to_string().contains(
        "DPoS validator snapshot inconsistency: last commission change is in the future"
    ));
    assert_eq!(
        snapshot
            .validator_metadata
            .get(&validator)
            .unwrap()
            .commission,
        1_000
    );
    assert_eq!(
        snapshot
            .validator_metadata
            .get(&validator)
            .unwrap()
            .last_commission_change,
        10
    );

    snapshot
        .validator_metadata
        .get_mut(&validator)
        .unwrap()
        .last_commission_change = 5;
    let exact_delta = final_chain
        .apply_dpos_commission_update(&mut snapshot, owner, validator, 1_500u16, 6.into())
        .unwrap();
    assert_eq!(exact_delta.status_code, 1);
    assert_eq!(
        exact_delta.logs,
        vec![dpos_commission_set_log(validator, 1_500).unwrap()]
    );
    assert_eq!(
        snapshot
            .validator_metadata
            .get(&validator)
            .unwrap()
            .commission,
        1_500
    );
    assert_eq!(
        snapshot
            .validator_metadata
            .get(&validator)
            .unwrap()
            .last_commission_change,
        6
    );

    let mut exact_max_snapshot = final_chain.dpos_snapshot(0.into()).unwrap();
    exact_max_snapshot
        .total_stakes
        .insert(validator, stored_amount(U256::from(10_000u64)));
    if let Some(metadata) = exact_max_snapshot.validator_metadata.get_mut(&validator) {
        metadata.commission = 9_500;
        metadata.last_commission_change = 5;
    }
    let exact_max = final_chain
        .apply_dpos_commission_update(
            &mut exact_max_snapshot,
            owner,
            validator,
            DPOS_MAX_COMMISSION,
            6.into(),
        )
        .unwrap();
    assert_eq!(exact_max.status_code, 1);
    assert_eq!(
        exact_max_snapshot
            .validator_metadata
            .get(&validator)
            .unwrap()
            .commission,
        DPOS_MAX_COMMISSION
    );
    assert_eq!(
        exact_max.logs[0],
        dpos_commission_set_log(validator, DPOS_MAX_COMMISSION).unwrap()
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}
