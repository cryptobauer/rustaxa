use super::*;

#[test]
fn finalize_block_fails_delegate_does_not_block_later_tx_from_same_sender() {
    let path = temp_db_path("finalize-dpos-delegate-failed-contract-value-refund");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let period = 1u64;
    let owner = [0x44; 20];
    let recipient = [0x77; 20];
    let missing_validator = [0x99; 20];
    let delegate_value = 1_500u64;
    let gas_price = U256::from(1u64);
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
    let signing_key = SigningKey::from_slice(&[23u8; 32]).unwrap();
    let pbft_block = signed_pbft_block(&signing_key, period, 167);

    let delegate_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xD1,
        sender: owner,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 0,
        value: U256::from(delegate_value),
        gas_price,
        gas_limit: 100_000,
        data: delegate_input(missing_validator),
        rlp: vec![0xc1, 0xd1],
    });
    let transfer_gas = intrinsic_gas(&[], false).unwrap();
    let transfer_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xD2,
        sender: owner,
        receiver: Some(recipient),
        nonce: 1,
        value: U256::zero(),
        gas_price,
        gas_limit: transfer_gas,
        data: vec![],
        rlp: vec![0xc1, 0xd2],
    });

    let delegate_tx_gas = DPOS_DELEGATE_GAS + intrinsic_gas(&delegate_tx.data, false).unwrap();
    let owner_balance_before =
        U256::from(delegate_tx_gas + transfer_gas + 100_000u64 + delegate_value - 1);
    write_period_data(
        &storage,
        period,
        &pbft_block,
        &[delegate_tx.rlp.clone(), transfer_tx.rlp.clone()],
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

    let (_header_rlp, receipts) = final_chain
        .finalize_block(
            pbft_block,
            vec![delegate_tx.clone(), transfer_tx.clone()],
            vec![],
        )
        .unwrap();

    assert_eq!(receipts.len(), 2);
    assert_eq!(
        receipt_fields(&receipts[0]),
        (0, delegate_tx_gas, delegate_tx_gas)
    );
    assert_eq!(
        receipt_fields(&receipts[1]),
        (1, transfer_gas, delegate_tx_gas + transfer_gas)
    );
    let owner_account = final_chain.account(owner).unwrap().unwrap();
    assert_eq!(owner_account.nonce, 2);
    assert_eq!(
        *owner_account.balance.as_u256(),
        owner_balance_before - U256::from(delegate_tx_gas + transfer_gas)
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalize_block_fails_first_delegate_below_minimum_deposit() {
    let path = temp_db_path("finalize-dpos-delegate-below-minimum");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let period = 1u64;
    let owner = [0x45; 20];
    let validator = [0x46; 20];
    let minimum_deposit = U256::from(1_000u64);
    let delegate_value = U256::from(500u64);
    let gas_price = U256::from(1u64);
    let genesis_dpos_config = GenesisDposConfig {
        eligibility_balance_threshold: DposTokenAmount::from(U256::from(1_000u64)),
        vote_eligibility_balance_step: DposTokenAmount::from(U256::from(1_000u64)),
        validator_maximum_stake: DposTokenAmount::from(U256::from(30_000u64)),
        minimum_deposit: DposTokenAmount::from(minimum_deposit),
        commission_change_delta: 0,
        commission_change_frequency: 0,
        delegation_delay: 0,
        dag_vdf_sortition_total_vote_count_until_period: 0.into(),
    };
    let signing_key = SigningKey::from_slice(&[24u8; 32]).unwrap();
    let pbft_block = signed_pbft_block(&signing_key, period, 168);

    let delegate_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xD3,
        sender: owner,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 0,
        value: delegate_value,
        gas_price,
        gas_limit: 100_000,
        data: delegate_input(validator),
        rlp: vec![0xc1, 0xd3],
    });
    let owner_balance_before = U256::from(5_000_000u64);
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
        vec![genesis_validator(validator, U256::from(10_000u64))],
        genesis_dpos_config,
    )
    .unwrap();
    let dpos_contract_balance_before = balance_of(&final_chain, DPOS_CONTRACT_ADDRESS);
    let delegate_tx_gas =
        expected_native_contract_tx_gas(&final_chain, period.into(), &delegate_tx);

    let (_header_rlp, receipts) = final_chain
        .finalize_block(pbft_block, vec![delegate_tx.clone()], vec![])
        .unwrap();

    assert_eq!(receipts.len(), 1);
    assert_eq!(
        receipt_fields(&receipts[0]),
        (0, delegate_tx_gas, delegate_tx_gas)
    );
    assert_eq!(
        balance_of(&final_chain, DPOS_CONTRACT_ADDRESS),
        dpos_contract_balance_before
    );
    let owner_account = final_chain.account(owner).unwrap().unwrap();
    assert_eq!(owner_account.nonce, 1);
    assert_eq!(
        *owner_account.balance.as_u256(),
        owner_balance_before - U256::from(delegate_tx_gas)
    );
    let snapshot = final_chain.dpos_snapshot(period.into()).unwrap();
    assert_eq!(
        u256_from_big_endian(
            &snapshot
                .total_stakes
                .get(&validator)
                .expect("missing validator stake in snapshot")
                .to_snapshot_bytes()
        ),
        U256::from(10_000u64)
    );
    assert_eq!(snapshot.total_vote_count, 10);
    assert!(
        snapshot
            .delegations
            .get(&validator)
            .and_then(|delegations| delegations.get(&owner))
            .is_none()
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalize_block_fails_delegate_to_exceed_maximum_stake() {
    let path = temp_db_path("finalize-dpos-delegate-exceeds-max-stake");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let period = 1u64;
    let owner = [0x47; 20];
    let validator = [0x48; 20];
    let delegate_value = U256::from(600u64);
    let gas_price = U256::from(2u64);
    let genesis_dpos_config = GenesisDposConfig {
        eligibility_balance_threshold: DposTokenAmount::from(U256::from(1_000u64)),
        vote_eligibility_balance_step: DposTokenAmount::from(U256::from(1_000u64)),
        validator_maximum_stake: DposTokenAmount::from(U256::from(30_000u64)),
        minimum_deposit: DposTokenAmount::from(U256::from(1_000u64)),
        commission_change_delta: 0,
        commission_change_frequency: 0,
        delegation_delay: 0,
        dag_vdf_sortition_total_vote_count_until_period: 0.into(),
    };
    let signing_key = SigningKey::from_slice(&[25u8; 32]).unwrap();
    let pbft_block = signed_pbft_block(&signing_key, period, 169);

    let delegate_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xD4,
        sender: owner,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 0,
        value: delegate_value,
        gas_price,
        gas_limit: 100_000,
        data: delegate_input(validator),
        rlp: vec![0xc1, 0xd4],
    });
    let owner_balance_before = U256::from(5_000_000u64);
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
        vec![genesis_validator(validator, U256::from(29_500u64))],
        genesis_dpos_config,
    )
    .unwrap();
    let dpos_contract_balance_before = balance_of(&final_chain, DPOS_CONTRACT_ADDRESS);

    let delegate_tx_gas =
        expected_native_contract_tx_gas(&final_chain, period.into(), &delegate_tx);
    let (_header_rlp, receipts) = final_chain
        .finalize_block(pbft_block, vec![delegate_tx.clone()], vec![])
        .unwrap();

    assert_eq!(receipts.len(), 1);
    assert_eq!(
        receipt_fields(&receipts[0]),
        (0, delegate_tx_gas, delegate_tx_gas)
    );
    assert_eq!(
        balance_of(&final_chain, DPOS_CONTRACT_ADDRESS),
        dpos_contract_balance_before
    );
    let owner_account = final_chain.account(owner).unwrap().unwrap();
    assert_eq!(owner_account.nonce, 1);
    assert_eq!(
        *owner_account.balance.as_u256(),
        owner_balance_before - U256::from(delegate_tx_gas) * gas_price
    );
    let snapshot = final_chain.dpos_snapshot(period.into()).unwrap();
    assert_eq!(
        u256_from_big_endian(
            &snapshot
                .total_stakes
                .get(&validator)
                .expect("missing validator stake in snapshot")
                .to_snapshot_bytes()
        ),
        U256::from(29_500u64)
    );
    assert_eq!(snapshot.total_vote_count, 29);
    assert!(
        snapshot
            .delegations
            .get(&validator)
            .and_then(|delegations| delegations.get(&owner))
            .is_none()
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalize_block_supports_delegate_below_minimum_top_up_if_delegate_exists() {
    let path = temp_db_path("finalize-dpos-delegate-below-minimum-top-up");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let period = 1u64;
    let owner = [0x49; 20];
    let validator = [0x4a; 20];
    let minimum_deposit = U256::from(1_000u64);
    let gas_price = U256::from(1u64);
    let genesis_dpos_config = GenesisDposConfig {
        eligibility_balance_threshold: DposTokenAmount::from(U256::from(1_000u64)),
        vote_eligibility_balance_step: DposTokenAmount::from(U256::from(1_000u64)),
        validator_maximum_stake: DposTokenAmount::from(U256::from(30_000u64)),
        minimum_deposit: DposTokenAmount::from(minimum_deposit),
        commission_change_delta: 0,
        commission_change_frequency: 0,
        delegation_delay: 0,
        dag_vdf_sortition_total_vote_count_until_period: 0.into(),
    };
    let signing_key = SigningKey::from_slice(&[26u8; 32]).unwrap();
    let pbft_block = signed_pbft_block(&signing_key, period, 170);

    let initial_delegate_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xD5,
        sender: owner,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 0,
        value: U256::from(2_000u64),
        gas_price,
        gas_limit: 100_000,
        data: delegate_input(validator),
        rlp: vec![0xc1, 0xd5],
    });
    let topup_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xD6,
        sender: owner,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 1,
        value: U256::from(100u64),
        gas_price,
        gas_limit: 100_000,
        data: delegate_input(validator),
        rlp: vec![0xc1, 0xd6],
    });
    let owner_balance_before = U256::from(5_000_000u64);
    write_period_data(
        &storage,
        period,
        &pbft_block,
        &[initial_delegate_tx.rlp.clone(), topup_tx.rlp.clone()],
    );
    let final_chain = FinalChain::new(
        storage.clone(),
        300_000.into(),
        0,
        vec![genesis_account(owner, owner_balance_before)],
        vec![genesis_validator(validator, U256::from(10_000u64))],
        genesis_dpos_config,
    )
    .unwrap();
    let dpos_contract_balance_before = balance_of(&final_chain, DPOS_CONTRACT_ADDRESS);

    let initial_tx_gas =
        expected_native_contract_tx_gas(&final_chain, period.into(), &initial_delegate_tx);
    let topup_tx_gas = expected_native_contract_tx_gas(&final_chain, period.into(), &topup_tx);
    let expected_total_gas = initial_tx_gas + topup_tx_gas;
    let (_header_rlp, receipts) = final_chain
        .finalize_block(
            pbft_block,
            vec![initial_delegate_tx.clone(), topup_tx.clone()],
            vec![],
        )
        .unwrap();

    assert_eq!(receipts.len(), 2);
    assert_eq!(
        receipt_fields(&receipts[0]),
        (1, initial_tx_gas, initial_tx_gas)
    );
    assert_eq!(
        receipt_fields(&receipts[1]),
        (1, topup_tx_gas, expected_total_gas)
    );
    assert_eq!(
        balance_of(&final_chain, DPOS_CONTRACT_ADDRESS) - dpos_contract_balance_before,
        U256::from(2_100u64)
    );
    let owner_account = final_chain.account(owner).unwrap().unwrap();
    assert_eq!(owner_account.nonce, 2);
    assert_eq!(
        *owner_account.balance.as_u256(),
        owner_balance_before - U256::from(2_100u64 + expected_total_gas)
    );
    let snapshot = final_chain.dpos_snapshot(period.into()).unwrap();
    assert_eq!(
        u256_from_big_endian(
            &snapshot
                .delegations
                .get(&validator)
                .expect("missing delegation collection")
                .get(&owner)
                .expect("missing owner delegation")
                .to_snapshot_bytes(),
        ),
        U256::from(2_100u64)
    );
    assert_eq!(
        u256_from_big_endian(
            &snapshot
                .total_stakes
                .get(&validator)
                .expect("missing validator stake in snapshot")
                .to_snapshot_bytes()
        ),
        U256::from(12_100u64)
    );
    assert_eq!(snapshot.total_vote_count, 12);

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}
