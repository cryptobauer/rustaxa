use super::*;

#[test]
fn finalize_block_redelegate_treats_zero_maximum_stake_as_unlimited() {
    let path = temp_db_path("finalize-dpos-redelegate-zero-maximum");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let period = 1u64;
    let first_validator_key = SigningKey::from_slice(&[0xC1u8; 32]).unwrap();
    let second_validator_key = SigningKey::from_slice(&[0xC2u8; 32]).unwrap();
    let pbft_signing_key = SigningKey::from_slice(&[0xC3u8; 32]).unwrap();
    let first_validator: [u8; 20] = address_from_signing_key(&first_validator_key).into();
    let second_validator: [u8; 20] = address_from_signing_key(&second_validator_key).into();
    let pbft_block = signed_pbft_block(&pbft_signing_key, period, 153);
    let redelegate_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xC4,
        sender: first_validator,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 0,
        value: U256::zero(),
        gas_price: U256::zero(),
        gas_limit: 150_000,
        data: redelegate_input(first_validator, second_validator, U256::from(3_000u64)),
        rlp: vec![0xc1, 0xC4],
    });
    write_period_data(
        &storage,
        period,
        &pbft_block,
        std::slice::from_ref(&redelegate_tx.rlp),
    );
    let genesis_dpos_config = GenesisDposConfig {
        eligibility_balance_threshold: DposTokenAmount::from(U256::from(1_000u64)),
        vote_eligibility_balance_step: DposTokenAmount::from(U256::from(1_000u64)),
        validator_maximum_stake: DposTokenAmount::zero(),
        minimum_deposit: DposTokenAmount::from(U256::from(1_000u64)),
        commission_change_delta: 0,
        commission_change_frequency: 0,
        delegation_delay: 0,
        dag_vdf_sortition_total_vote_count_until_period: 0.into(),
    };
    let final_chain = FinalChain::new(
        storage.clone(),
        200_000.into(),
        0,
        vec![genesis_account(first_validator, U256::from(2_000_000u64))],
        vec![
            genesis_validator_with_metadata(
                first_validator,
                U256::from(10_000u64),
                first_validator,
                0,
                "first",
                "endpoint",
            ),
            genesis_validator_with_metadata(
                second_validator,
                U256::from(2_000u64),
                second_validator,
                0,
                "second",
                "endpoint",
            ),
        ],
        genesis_dpos_config,
    )
    .unwrap();

    let (_, receipts) = final_chain
        .finalize_block(pbft_block, vec![redelegate_tx], vec![])
        .unwrap();
    assert_eq!(receipt_fields(&receipts[0]).0, 1);
    let snapshot = final_chain.dpos_snapshot(period.into()).unwrap();
    assert_eq!(
        snapshot
            .total_stakes
            .get(&first_validator)
            .unwrap()
            .as_u256(),
        U256::from(7_000u64)
    );
    assert_eq!(
        snapshot
            .total_stakes
            .get(&second_validator)
            .unwrap()
            .as_u256(),
        U256::from(5_000u64)
    );
    assert_eq!(snapshot.total_vote_count, 12);

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalize_block_redelegate_to_maxed_destination_rolls_back_without_state_mutation() {
    let path = temp_db_path("finalize-dpos-redelegate-maxed-destination-failure");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let period = 1u64;
    let first_validator_key = SigningKey::from_slice(&[19u8; 32]).unwrap();
    let second_validator_key = SigningKey::from_slice(&[20u8; 32]).unwrap();
    let pbft_signing_key = SigningKey::from_slice(&[21u8; 32]).unwrap();
    let first_validator = address_from_signing_key(&first_validator_key).into();
    let second_validator = address_from_signing_key(&second_validator_key).into();
    let first_validator_proof =
        register_validator_proof(&first_validator_key, first_validator, None);
    let second_validator_proof =
        register_validator_proof(&second_validator_key, second_validator, None);
    let transfer_receiver = [0x46; 20];
    let owner = first_validator;
    let gas_price = U256::from(2u64);
    let owner_balance_before = U256::from(1_000_000u64);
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
    let pbft_block = signed_pbft_block(&pbft_signing_key, period, 152);

    let register_first_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xB0,
        sender: owner,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 0,
        value: U256::from(10_000u64),
        gas_price,
        gas_limit: 150_000,
        data: register_validator_input(
            first_validator,
            &first_validator_proof,
            [0xA5; 32],
            10,
            "first",
            "endpoint",
        ),
        rlp: vec![0xc1, 0xa1],
    });
    let register_second_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xB1,
        sender: owner,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 1,
        value: U256::from(30_000u64),
        gas_price,
        gas_limit: 150_000,
        data: register_validator_input(
            second_validator,
            &second_validator_proof,
            [0xA6; 32],
            10,
            "second",
            "endpoint",
        ),
        rlp: vec![0xc1, 0xa2],
    });
    let redelegate_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xB2,
        sender: owner,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 2,
        value: U256::zero(),
        gas_price,
        gas_limit: 150_000,
        data: redelegate_input(first_validator, second_validator, U256::from(1_000u64)),
        rlp: vec![0xc1, 0xa3],
    });
    let transfer_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xB3,
        sender: owner,
        receiver: Some(transfer_receiver),
        nonce: 3,
        value: U256::from(25_000u64),
        gas_price,
        gas_limit: 100_000,
        data: vec![],
        rlp: vec![0xc1, 0xb3],
    });

    write_period_data(
        &storage,
        period,
        &pbft_block,
        &[
            register_first_tx.rlp.clone(),
            register_second_tx.rlp.clone(),
            redelegate_tx.rlp.clone(),
            transfer_tx.rlp.clone(),
        ],
    );
    let final_chain = FinalChain::new(
        storage.clone(),
        400_000.into(),
        0,
        vec![genesis_account(owner, owner_balance_before)],
        vec![],
        genesis_dpos_config,
    )
    .unwrap();

    let register_first_tx_gas =
        expected_native_contract_tx_gas(&final_chain, period.into(), &register_first_tx);
    let register_second_tx_gas =
        expected_native_contract_tx_gas(&final_chain, period.into(), &register_second_tx);
    let redelegate_tx_gas =
        expected_native_contract_tx_gas(&final_chain, period.into(), &redelegate_tx);
    let transfer_tx_gas =
        expected_native_contract_tx_gas(&final_chain, period.into(), &transfer_tx);
    let total_gas_cost =
        register_first_tx_gas + register_second_tx_gas + redelegate_tx_gas + transfer_tx_gas;

    let expected_snapshot_first_stake = U256::from(10_000u64);
    let expected_snapshot_second_stake = U256::from(30_000u64);

    let (_header_rlp, receipts) = final_chain
        .finalize_block(
            pbft_block,
            vec![
                register_first_tx,
                register_second_tx,
                redelegate_tx,
                transfer_tx,
            ],
            vec![],
        )
        .unwrap();

    assert_eq!(receipts.len(), 4);
    assert_eq!(
        receipt_fields(&receipts[0]),
        (1, register_first_tx_gas, register_first_tx_gas)
    );
    assert_eq!(
        receipt_fields(&receipts[1]),
        (
            1,
            register_second_tx_gas,
            register_first_tx_gas + register_second_tx_gas
        )
    );
    assert_eq!(
        receipt_fields(&receipts[2]),
        (
            0,
            redelegate_tx_gas,
            register_first_tx_gas + register_second_tx_gas + redelegate_tx_gas
        )
    );
    assert!(
        receipt_logs(&receipts[2]).is_empty(),
        "failed redelegation must emit no logs"
    );
    assert_eq!(
        receipt_fields(&receipts[3]),
        (
            1,
            transfer_tx_gas,
            register_first_tx_gas + register_second_tx_gas + redelegate_tx_gas + transfer_tx_gas
        )
    );

    let snapshot = final_chain.dpos_snapshot(period.into()).unwrap();
    assert_eq!(
        u256_from_big_endian(
            &snapshot
                .total_stakes
                .get(&first_validator)
                .expect("missing first validator stake")
                .to_snapshot_bytes(),
        ),
        expected_snapshot_first_stake
    );
    assert_eq!(
        u256_from_big_endian(
            &snapshot
                .total_stakes
                .get(&second_validator)
                .expect("missing second validator stake")
                .to_snapshot_bytes(),
        ),
        expected_snapshot_second_stake
    );
    assert_eq!(
        u256_from_big_endian(
            &snapshot
                .delegations
                .get(&first_validator)
                .expect("missing first validator delegations")
                .get(&first_validator)
                .expect("missing first validator self delegation")
                .to_snapshot_bytes(),
        ),
        expected_snapshot_first_stake
    );
    assert_eq!(
        u256_from_big_endian(
            &snapshot
                .delegations
                .get(&second_validator)
                .expect("missing second validator delegations")
                .get(&owner)
                .expect("missing second registration owner delegation")
                .to_snapshot_bytes(),
        ),
        expected_snapshot_second_stake,
        "failed redelegation must restore the destination registration delegation"
    );
    assert_eq!(snapshot.total_vote_count, 40);

    let expected_sender_balance = owner_balance_before
        - U256::from(10_000u64)
        - U256::from(30_000u64)
        - U256::from(total_gas_cost) * gas_price
        - U256::from(25_000u64);
    assert_eq!(balance_of(&final_chain, owner), expected_sender_balance);
    assert_eq!(
        balance_of(&final_chain, transfer_receiver),
        U256::from(25_000u64)
    );
    assert_eq!(final_chain.account(owner).unwrap().unwrap().nonce, 4);

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn redelegate_corrections_are_ordered_atomic_and_preserve_principal_policy() {
    let path = temp_db_path("redelegate-correction-transition");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let mut final_chain = new_final_chain(storage.clone(), 200_000, 0, vec![], vec![]);
    let validator = [0x22; 20];
    let delegator = [0x11; 20];
    final_chain.rewards_config.fix_redelegate_block_num = 2.into();
    final_chain.rewards_config.redelegations = vec![RedelegationCorrection {
        validator,
        delegator,
        amount: DposTokenAmount::from(U256::from(1_000u64)),
    }];

    let mut snapshot = sample_dpos_snapshot_with_undelegations();
    snapshot
        .reward_reference_graph
        .write_cursor(validator, delegator, 1)
        .unwrap();
    snapshot
        .reward_reference_graph
        .overwrite_validator_head_stale(validator, 0)
        .unwrap();
    snapshot
        .redelegate_same_validator_corruption
        .insert(validator);
    let before_activation = snapshot.clone();
    final_chain
        .apply_redelegate_hardfork_corrections(&mut snapshot, 1.into())
        .unwrap();
    assert_eq!(snapshot, before_activation);

    final_chain
        .apply_redelegate_hardfork_corrections(&mut snapshot, 2.into())
        .unwrap();
    assert_eq!(
        snapshot.total_stakes[&validator].as_u256(),
        U256::from(9_000u64)
    );
    assert_eq!(
        snapshot.delegations[&validator][&delegator].as_u256(),
        U256::from(10_000u64),
        "the hardfork fixes aggregate inflation without changing principal"
    );
    assert_eq!(snapshot.vote_counts[&validator], 0);
    assert_eq!(snapshot.total_vote_count, 7);
    assert!(
        snapshot
            .redelegate_same_validator_corruption
            .contains(&validator)
    );

    final_chain.rewards_config.redelegations = vec![
        RedelegationCorrection {
            validator,
            delegator,
            amount: DposTokenAmount::from(U256::one()),
        },
        RedelegationCorrection {
            validator,
            delegator,
            amount: DposTokenAmount::from(U256::from(20_000u64)),
        },
    ];
    snapshot = before_activation.clone();
    assert!(
        final_chain
            .apply_redelegate_hardfork_corrections(&mut snapshot, 2.into())
            .unwrap_err()
            .to_string()
            .contains("missing stale head marker")
    );
    assert_eq!(
        snapshot, before_activation,
        "a duplicate correction failure must not publish the first correction"
    );

    final_chain.rewards_config.redelegations = vec![RedelegationCorrection {
        validator,
        delegator,
        amount: DposTokenAmount::from(U256::from(20_000u64)),
    }];
    assert!(
        final_chain
            .apply_redelegate_hardfork_corrections(&mut snapshot, 2.into())
            .unwrap_err()
            .to_string()
            .contains("underflows stake")
    );
    assert_eq!(snapshot, before_activation);

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}
