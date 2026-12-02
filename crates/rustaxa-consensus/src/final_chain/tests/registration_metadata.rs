use super::*;

#[test]
fn finalize_block_registers_dpos_validator_rejects_commission_above_maximum_and_accepts_boundary() {
    let path = temp_db_path("finalize-dpos-register-validator-commission-boundary");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let period = 1u64;
    let owner = [0x38; 20];
    let too_high_commission_key = SigningKey::from_slice(&[25u8; 32]).unwrap();
    let too_high_commission_validator = address_from_signing_key(&too_high_commission_key).into();
    let too_high_commission_proof = register_validator_proof(
        &too_high_commission_key,
        too_high_commission_validator,
        None,
    );
    let max_commission_key = SigningKey::from_slice(&[26u8; 32]).unwrap();
    let max_commission_validator = address_from_signing_key(&max_commission_key).into();
    let max_commission_proof =
        register_validator_proof(&max_commission_key, max_commission_validator, None);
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
    let pbft_block = signed_pbft_block(&too_high_commission_key, period, 147);

    let too_high_commission_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xC2,
        sender: owner,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 0,
        value: U256::from(5_000u64),
        gas_price: U256::from(2u64),
        gas_limit: 150_000,
        data: register_validator_input(
            too_high_commission_validator,
            &too_high_commission_proof,
            [0xA5; 32],
            10001,
            "commission too high",
            "endpoint",
        ),
        rlp: vec![0xc1, 0xc2],
    });
    let max_commission_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xC3,
        sender: owner,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 1,
        value: U256::from(5_000u64),
        gas_price: U256::from(2u64),
        gas_limit: 150_000,
        data: register_validator_input(
            max_commission_validator,
            &max_commission_proof,
            [0xA6; 32],
            10000,
            "commission max",
            "endpoint",
        ),
        rlp: vec![0xc1, 0xc3],
    });
    write_period_data(
        &storage,
        period,
        &pbft_block,
        &[
            too_high_commission_tx.rlp.clone(),
            max_commission_tx.rlp.clone(),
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
    let too_high_gas =
        expected_native_contract_tx_gas(&final_chain, period.into(), &too_high_commission_tx);
    let max_gas = expected_native_contract_tx_gas(&final_chain, period.into(), &max_commission_tx);
    let (_header_rlp, receipts) = final_chain
        .finalize_block(
            pbft_block,
            vec![too_high_commission_tx, max_commission_tx],
            vec![],
        )
        .unwrap();
    assert_eq!(receipts.len(), 2);
    assert_eq!(
        receipt_fields(&receipts[0]),
        (0, too_high_gas, too_high_gas)
    );
    assert_eq!(
        receipt_fields(&receipts[1]),
        (1, max_gas, too_high_gas + max_gas)
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalize_block_registers_dpos_validator_vrf_endpoint_description_boundaries_and_malformed_65_signature()
 {
    let path = temp_db_path("finalize-dpos-register-validator-bounds-metadata");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let period = 1u64;
    let owner = [0x39; 20];
    let endpoint_key = SigningKey::from_slice(&[27u8; 32]).unwrap();
    let endpoint_validator = address_from_signing_key(&endpoint_key).into();
    let endpoint_proof = register_validator_proof(&endpoint_key, endpoint_validator, None);
    let description_key = SigningKey::from_slice(&[28u8; 32]).unwrap();
    let description_validator = address_from_signing_key(&description_key).into();
    let description_proof = register_validator_proof(&description_key, description_validator, None);
    let malformed_signature_key = SigningKey::from_slice(&[29u8; 32]).unwrap();
    let malformed_signature_validator = address_from_signing_key(&malformed_signature_key).into();
    let vrf33_key = SigningKey::from_slice(&[30u8; 32]).unwrap();
    let vrf33_validator = address_from_signing_key(&vrf33_key).into();
    let vrf33_proof = register_validator_proof(&vrf33_key, vrf33_validator, None);
    let utf8_boundary_key = SigningKey::from_slice(&[31u8; 32]).unwrap();
    let utf8_boundary_validator = address_from_signing_key(&utf8_boundary_key).into();
    let utf8_boundary_proof =
        register_validator_proof(&utf8_boundary_key, utf8_boundary_validator, None);
    let utf8_over_key = SigningKey::from_slice(&[32u8; 32]).unwrap();
    let utf8_over_validator = address_from_signing_key(&utf8_over_key).into();
    let utf8_over_proof = register_validator_proof(&utf8_over_key, utf8_over_validator, None);
    let utf8_boundary_description = "é".repeat(DPOS_MAX_DESCRIPTION_LENGTH / 2);
    let invalid_utf8_description = vec![0xC1u8, 0xC3u8];
    let malformed_65_signature = {
        let mut bytes = [0u8; 65];
        bytes[64] = 27;
        bytes.to_vec()
    };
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
    let pbft_block = signed_pbft_block(&endpoint_key, period, 148);

    let endpoint_too_long = "e".repeat(DPOS_MAX_ENDPOINT_LENGTH + 1);
    let endpoint_ok = "e".repeat(DPOS_MAX_ENDPOINT_LENGTH);
    let description_too_long = "d".repeat(DPOS_MAX_DESCRIPTION_LENGTH + 1);
    let description_ok = "d".repeat(DPOS_MAX_DESCRIPTION_LENGTH);
    let long_vrf_key = vec![0x11u8; 33];

    let malformed_signature_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xC4,
        sender: owner,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 0,
        value: U256::from(5_000u64),
        gas_price: U256::from(2u64),
        gas_limit: 150_000,
        data: register_validator_input(
            malformed_signature_validator,
            &malformed_65_signature,
            [0xA5; 32],
            10,
            "malformed signature",
            "endpoint",
        ),
        rlp: vec![0xc1, 0xc4],
    });
    let endpoint_too_long_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xC5,
        sender: owner,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 1,
        value: U256::from(5_000u64),
        gas_price: U256::from(2u64),
        gas_limit: 150_000,
        data: register_validator_input(
            endpoint_validator,
            &endpoint_proof,
            [0xA5; 32],
            10,
            "endpoint too long",
            &endpoint_too_long,
        ),
        rlp: vec![0xc1, 0xc5],
    });
    let endpoint_ok_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xC6,
        sender: owner,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 2,
        value: U256::from(5_000u64),
        gas_price: U256::from(2u64),
        gas_limit: 150_000,
        data: register_validator_input(
            endpoint_validator,
            &endpoint_proof,
            [0xA6; 32],
            10,
            "endpoint max",
            &endpoint_ok,
        ),
        rlp: vec![0xc1, 0xc6],
    });
    let description_too_long_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xC7,
        sender: owner,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 3,
        value: U256::from(5_000u64),
        gas_price: U256::from(2u64),
        gas_limit: 150_000,
        data: register_validator_input(
            endpoint_validator,
            &endpoint_proof,
            [0xA7; 32],
            10,
            &description_too_long,
            "endpoint",
        ),
        rlp: vec![0xc1, 0xc7],
    });
    let description_ok_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xC8,
        sender: owner,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 4,
        value: U256::from(5_000u64),
        gas_price: U256::from(2u64),
        gas_limit: 150_000,
        data: register_validator_input(
            description_validator,
            &description_proof,
            [0xA8; 32],
            10,
            &description_ok,
            &endpoint_ok,
        ),
        rlp: vec![0xc1, 0xc8],
    });
    let description_utf8_ok_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xC9,
        sender: owner,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 5,
        value: U256::from(5_000u64),
        gas_price: U256::from(2u64),
        gas_limit: 150_000,
        data: register_validator_input(
            utf8_boundary_validator,
            &utf8_boundary_proof,
            [0xA9; 32],
            10,
            &utf8_boundary_description,
            &endpoint_ok,
        ),
        rlp: vec![0xc1, 0xc9],
    });
    let description_invalid_utf8_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xCA,
        sender: owner,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 6,
        value: U256::from(5_000u64),
        gas_price: U256::from(2u64),
        gas_limit: 150_000,
        data: register_validator_input_with_metadata_bytes(
            utf8_over_validator,
            &utf8_over_proof,
            &[0xAAu8; 32],
            10,
            &invalid_utf8_description,
            endpoint_ok.as_bytes(),
        ),
        rlp: vec![0xc1, 0xca],
    });
    let vrf33_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xCB,
        sender: owner,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 7,
        value: U256::from(5_000u64),
        gas_price: U256::from(2u64),
        gas_limit: 150_000,
        data: register_validator_input_with_raw_vrf(
            vrf33_validator,
            &vrf33_proof,
            &long_vrf_key,
            10,
            "vrf 33",
            &endpoint_ok,
        ),
        rlp: vec![0xc1, 0xcb],
    });

    write_period_data(
        &storage,
        period,
        &pbft_block,
        &[
            malformed_signature_tx.rlp.clone(),
            endpoint_too_long_tx.rlp.clone(),
            endpoint_ok_tx.rlp.clone(),
            description_too_long_tx.rlp.clone(),
            description_ok_tx.rlp.clone(),
            description_utf8_ok_tx.rlp.clone(),
            description_invalid_utf8_tx.rlp.clone(),
            vrf33_tx.rlp.clone(),
        ],
    );
    let final_chain = FinalChain::new(
        storage.clone(),
        1_200_000.into(),
        0,
        vec![genesis_account(owner, U256::from(5_000_000u64))],
        vec![],
        genesis_dpos_config,
    )
    .unwrap();
    let txs = vec![
        malformed_signature_tx,
        endpoint_too_long_tx,
        endpoint_ok_tx,
        description_too_long_tx,
        description_ok_tx,
        description_utf8_ok_tx,
        description_invalid_utf8_tx,
        vrf33_tx,
    ];
    let malformed_signature_gas =
        expected_native_contract_tx_gas(&final_chain, period.into(), &txs[0]);
    let endpoint_too_long_gas =
        expected_native_contract_tx_gas(&final_chain, period.into(), &txs[1]);
    let endpoint_ok_gas = expected_native_contract_tx_gas(&final_chain, period.into(), &txs[2]);
    let description_too_long_gas =
        expected_native_contract_tx_gas(&final_chain, period.into(), &txs[3]);
    let description_ok_gas = expected_native_contract_tx_gas(&final_chain, period.into(), &txs[4]);
    let description_utf8_ok_gas =
        expected_native_contract_tx_gas(&final_chain, period.into(), &txs[5]);
    let description_invalid_utf8_gas =
        expected_native_contract_tx_gas(&final_chain, period.into(), &txs[6]);
    let vrf33_gas = expected_native_contract_tx_gas(&final_chain, period.into(), &txs[7]);
    let (_header_rlp, receipts) = final_chain.finalize_block(pbft_block, txs, vec![]).unwrap();
    assert_eq!(receipts.len(), 8);
    assert_eq!(
        receipt_fields(&receipts[0]),
        (0, malformed_signature_gas, malformed_signature_gas)
    );
    assert_eq!(
        receipt_fields(&receipts[1]),
        (
            0,
            endpoint_too_long_gas,
            malformed_signature_gas + endpoint_too_long_gas
        )
    );
    assert_eq!(
        receipt_fields(&receipts[2]),
        (
            1,
            endpoint_ok_gas,
            malformed_signature_gas + endpoint_too_long_gas + endpoint_ok_gas
        )
    );
    assert_eq!(
        receipt_fields(&receipts[3]),
        (
            0,
            description_too_long_gas,
            malformed_signature_gas
                + endpoint_too_long_gas
                + endpoint_ok_gas
                + description_too_long_gas
        )
    );
    assert_eq!(
        receipt_fields(&receipts[4]),
        (
            1,
            description_ok_gas,
            malformed_signature_gas
                + endpoint_too_long_gas
                + endpoint_ok_gas
                + description_too_long_gas
                + description_ok_gas
        )
    );
    assert_eq!(
        receipt_fields(&receipts[5]),
        (
            1,
            description_utf8_ok_gas,
            malformed_signature_gas
                + endpoint_too_long_gas
                + endpoint_ok_gas
                + description_too_long_gas
                + description_ok_gas
                + description_utf8_ok_gas
        )
    );
    assert_eq!(
        receipt_fields(&receipts[6]),
        (
            1,
            description_invalid_utf8_gas,
            malformed_signature_gas
                + endpoint_too_long_gas
                + endpoint_ok_gas
                + description_too_long_gas
                + description_ok_gas
                + description_utf8_ok_gas
                + description_invalid_utf8_gas
        )
    );
    assert_eq!(
        receipt_fields(&receipts[7]),
        (
            0,
            vrf33_gas,
            malformed_signature_gas
                + endpoint_too_long_gas
                + endpoint_ok_gas
                + description_too_long_gas
                + description_ok_gas
                + description_utf8_ok_gas
                + description_invalid_utf8_gas
                + vrf33_gas
        )
    );
    let snapshot = final_chain.dpos_snapshot(period.into()).unwrap();
    let metadata = snapshot
        .validator_metadata
        .get(&utf8_over_validator)
        .expect("expected invalid UTF-8 metadata to be persisted");
    assert_eq!(metadata.description, invalid_utf8_description);
    assert_eq!(metadata.endpoint, endpoint_ok.as_bytes());
    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}
