use super::*;

#[test]
fn finalize_block_supports_validator_owner_updates_and_failed_receipts() {
    let path = temp_db_path("finalize-dpos-validator-owner-updates");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let period = 1u64;
    let validator = [0x30; 20];
    let owner = [0x31; 20];
    let wrong_owner = [0x32; 20];
    let genesis_validator = genesis_validator_with_metadata(
        validator,
        U256::from(10_000u64),
        owner,
        1_000,
        "old description",
        "old endpoint",
    );
    let genesis_dpos_config = GenesisDposConfig {
        eligibility_balance_threshold: DposTokenAmount::from(U256::from(1_000u64)),
        vote_eligibility_balance_step: DposTokenAmount::from(U256::from(1_000u64)),
        validator_maximum_stake: DposTokenAmount::from(U256::from(30_000u64)),
        minimum_deposit: DposTokenAmount::zero(),
        commission_change_delta: 500,
        commission_change_frequency: 0,
        delegation_delay: 0,
        dag_vdf_sortition_total_vote_count_until_period: 0.into(),
    };
    let signing_key = SigningKey::from_slice(&[34u8; 32]).unwrap();
    let pbft = signed_pbft_block(&signing_key, period, 231);
    let failed_info_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xA0,
        sender: wrong_owner,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 0,
        value: U256::zero(),
        gas_price: U256::zero(),
        gas_limit: 100_000,
        data: set_validator_info_input(validator, "bad description", "bad endpoint"),
        rlp: vec![0xc1, 0xA0],
    });
    let info_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xA1,
        sender: owner,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 0,
        value: U256::zero(),
        gas_price: U256::zero(),
        gas_limit: 100_000,
        data: set_validator_info_input(validator, "new description", "new endpoint"),
        rlp: vec![0xc1, 0xA1],
    });
    let commission_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xA2,
        sender: owner,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 1,
        value: U256::zero(),
        gas_price: U256::zero(),
        gas_limit: 100_000,
        data: set_commission_input(validator, 1_500),
        rlp: vec![0xc1, 0xA2],
    });
    write_period_data(
        &storage,
        period,
        &pbft,
        &[
            failed_info_tx.rlp.clone(),
            info_tx.rlp.clone(),
            commission_tx.rlp.clone(),
        ],
    );
    let final_chain = FinalChain::new(
        storage.clone(),
        300_000.into(),
        0,
        vec![
            genesis_account(owner, U256::from(1_000_000u64)),
            genesis_account(wrong_owner, U256::from(1_000_000u64)),
        ],
        vec![genesis_validator.clone()],
        genesis_dpos_config.clone(),
    )
    .unwrap();

    let (_header_rlp, receipts) = final_chain
        .finalize_block(
            pbft,
            vec![
                failed_info_tx.clone(),
                info_tx.clone(),
                commission_tx.clone(),
            ],
            vec![],
        )
        .unwrap();
    let failed_info_tx_gas =
        expected_native_contract_tx_gas(&final_chain, period.into(), &failed_info_tx);
    let info_tx_gas = expected_native_contract_tx_gas(&final_chain, period.into(), &info_tx);
    let commission_tx_gas =
        expected_native_contract_tx_gas(&final_chain, period.into(), &commission_tx);
    let info_tx_cumulative_gas = failed_info_tx_gas + info_tx_gas;
    let commission_tx_cumulative_gas = info_tx_cumulative_gas + commission_tx_gas;
    assert_eq!(
        receipt_fields(&receipts[0]),
        (0, failed_info_tx_gas, failed_info_tx_gas)
    );
    assert!(receipt_logs(&receipts[0]).is_empty());
    assert_eq!(
        receipt_fields(&receipts[1]),
        (1, info_tx_gas, info_tx_cumulative_gas)
    );
    let info_logs = receipt_logs(&receipts[1]);
    assert_eq!(info_logs.len(), 1);
    assert_eq!(info_logs[0], dpos_validator_info_set_log(validator));
    assert_eq!(
        receipt_fields(&receipts[2]),
        (1, commission_tx_gas, commission_tx_cumulative_gas)
    );
    let commission_logs = receipt_logs(&receipts[2]);
    assert_eq!(commission_logs.len(), 1);
    assert_eq!(
        commission_logs[0],
        dpos_commission_set_log(validator, 1_500).unwrap()
    );

    let validator_info = final_chain
        .call(dpos_call_request(period, get_validator_input(validator)))
        .unwrap();
    assert_eq!(
        u256_from_big_endian(&validator_info.code_retval[96..128]),
        U256::from(1_500u64)
    );
    assert_eq!(
        u256_from_big_endian(&validator_info.code_retval[128..160]),
        U256::from(period)
    );
    let description_offset = u256_from_big_endian(&validator_info.code_retval[224..256]).as_usize();
    let endpoint_offset = u256_from_big_endian(&validator_info.code_retval[256..288]).as_usize();
    assert_abi_string_tail(
        &validator_info.code_retval,
        32,
        description_offset,
        "new description",
    );
    assert_abi_string_tail(
        &validator_info.code_retval,
        32,
        endpoint_offset,
        "new endpoint",
    );

    drop(final_chain);
    let final_chain = FinalChain::new(
        storage.clone(),
        300_000.into(),
        0,
        vec![
            genesis_account(owner, U256::from(1_000_000u64)),
            genesis_account(wrong_owner, U256::from(1_000_000u64)),
        ],
        vec![genesis_validator],
        genesis_dpos_config,
    )
    .unwrap();
    let validator_info = final_chain
        .call(dpos_call_request(period, get_validator_input(validator)))
        .unwrap();
    assert_eq!(
        u256_from_big_endian(&validator_info.code_retval[128..160]),
        U256::from(period)
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn apply_dpos_validator_info_update_rejects_orphan_metadata_rows() {
    let path = temp_db_path("finalize-dpos-validator-info-orphan-rows");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let owner = [0xD4; 20];
    let validator = [0xD5; 20];
    let final_chain = FinalChain::new(
        storage.clone(),
        100_000.into(),
        0,
        vec![genesis_account(owner, U256::from(1_000_000u64))],
        vec![genesis_validator_with_metadata(
            validator,
            U256::from(10_000u64),
            owner,
            1_500,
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
        .apply_dpos_validator_info_update(
            &mut snapshot,
            owner,
            validator,
            b"new description".to_vec(),
            b"new endpoint".to_vec(),
        )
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
            .description,
        b"validator".to_vec()
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn apply_dpos_validator_info_update_validation_precedes_orphan_snapshot_check() {
    let path = temp_db_path("finalize-dpos-validator-info-validation-order");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let owner = [0xA1; 20];
    let wrong_owner = [0xA2; 20];
    let validator = [0xA3; 20];
    let final_chain = FinalChain::new(
        storage.clone(),
        100_000.into(),
        0,
        vec![genesis_account(owner, U256::from(1_000_000u64))],
        vec![genesis_validator_with_metadata(
            validator,
            U256::from(10_000u64),
            owner,
            1_500,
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

    let outcome = final_chain
        .apply_dpos_validator_info_update(
            &mut snapshot,
            wrong_owner,
            validator,
            b"description".to_vec(),
            "e".repeat(DPOS_MAX_ENDPOINT_LENGTH + 1).into_bytes(),
        )
        .unwrap();
    assert_eq!(outcome.status_code, 0);
    assert_eq!(
        snapshot
            .validator_metadata
            .get(&validator)
            .unwrap()
            .description,
        b"validator".to_vec()
    );

    let outcome = final_chain
        .apply_dpos_validator_info_update(
            &mut snapshot,
            wrong_owner,
            validator,
            "d".repeat(DPOS_MAX_DESCRIPTION_LENGTH + 1).into_bytes(),
            b"endpoint".to_vec(),
        )
        .unwrap();
    assert_eq!(outcome.status_code, 0);
    assert_eq!(
        snapshot
            .validator_metadata
            .get(&validator)
            .unwrap()
            .description,
        b"validator".to_vec()
    );

    let outcome = final_chain
        .apply_dpos_validator_info_update(
            &mut snapshot,
            wrong_owner,
            validator,
            b"description".to_vec(),
            b"endpoint".to_vec(),
        )
        .unwrap();
    assert_eq!(outcome.status_code, 0);
    assert_eq!(
        snapshot
            .validator_metadata
            .get(&validator)
            .unwrap()
            .description,
        b"validator".to_vec()
    );

    let orphan_error = final_chain
        .apply_dpos_validator_info_update(
            &mut snapshot,
            owner,
            validator,
            b"description".to_vec(),
            b"endpoint".to_vec(),
        )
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
            .description,
        b"validator".to_vec()
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}
