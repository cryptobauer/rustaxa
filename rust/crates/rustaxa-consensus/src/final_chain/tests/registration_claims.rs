use super::*;

#[test]
fn finalize_block_supports_claim_commission_v1_pending_retention_then_confirm_delete_and_re_register_after_restart()
 {
    let path = temp_db_path("finalize-dpos-claim-commission-v1-pending-retain-then-delete");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let signing_key = SigningKey::from_slice(&[33u8; 32]).unwrap();
    let validator: [u8; 20] = address_from_signing_key(&signing_key).into();
    let owner = [0x30; 20];
    let tx_sender = [0x31; 20];
    let receiver = [0x32; 20];
    let first_period = 1u64;
    let second_period = 2u64;
    let third_period = 3u64;
    let fourth_period = 4u64;
    let fifth_period = 5u64;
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
    let rewards_config = FinalChainRewardsConfig {
        magnolia_period: 0.into(),
        // This lifecycle requires the Phala fix to clear the retained pool,
        // so confirming the final pending withdrawal can delete its owner.
        phalaenopsis_period: FinalChainBlockNumber::GENESIS,
        aspen_part_one_period: u64::MAX.into(),
        rewards_distribution_frequency: vec![(0.into(), 1)],
        ..Default::default()
    };

    let first_pbft = signed_pbft_block(&signing_key, first_period, 221);
    let first_transaction = test_transaction(TestTransactionInput {
        hash_byte: 0x91,
        sender: tx_sender,
        receiver: Some(receiver),
        nonce: 0,
        value: U256::from(1u64),
        gas_price: U256::from(2u64),
        gas_limit: 50_000,
        data: vec![],
        rlp: vec![0xc1, 0x91],
    });
    write_period_data(
        &storage,
        first_period,
        &first_pbft,
        std::slice::from_ref(&first_transaction.rlp),
    );
    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        100_000.into(),
        0,
        vec![
            genesis_account(tx_sender, U256::from(1_000_000u64)),
            genesis_account(owner, U256::from(1_000_000u64)),
            genesis_account(validator, U256::from(1_000_000u64)),
        ],
        vec![genesis_validator_with_metadata(
            validator,
            U256::from(10_000u64),
            owner,
            0,
            "validator",
            "endpoint",
        )],
        genesis_dpos_config.clone(),
        rewards_config.clone(),
    )
    .unwrap();

    let _ = final_chain
        .finalize_block(
            first_pbft,
            vec![first_transaction.clone()],
            vec![FinalizationDagBlock {
                author: validator,
                difficulty: 0,
                transaction_hashes: vec![first_transaction.hash],
            }],
        )
        .unwrap();

    let second_pbft = signed_pbft_block(&signing_key, second_period, 222);
    let undelegate_tx = test_transaction(TestTransactionInput {
        hash_byte: 0x92,
        sender: validator,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 0,
        value: U256::zero(),
        gas_price: U256::zero(),
        gas_limit: 100_000,
        data: undelegate_input(validator, U256::from(10_000u64)),
        rlp: vec![0xc1, 0x92],
    });
    write_period_data(
        &storage,
        second_period,
        &second_pbft,
        std::slice::from_ref(&undelegate_tx.rlp),
    );
    let (_header_rlp, undelegate_receipts) = final_chain
        .finalize_block(second_pbft, vec![undelegate_tx.clone()], vec![])
        .unwrap();
    let undelegate_tx_gas =
        expected_native_contract_tx_gas(&final_chain, second_period.into(), &undelegate_tx);
    assert_eq!(
        receipt_fields(&undelegate_receipts[0]),
        (1, undelegate_tx_gas, undelegate_tx_gas)
    );

    let third_pbft = signed_pbft_block(&signing_key, third_period, 223);
    let commission_claim_tx = test_transaction(TestTransactionInput {
        hash_byte: 0x93,
        sender: owner,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 0,
        value: U256::zero(),
        gas_price: U256::zero(),
        gas_limit: 100_000,
        data: claim_commission_rewards_input(validator),
        rlp: vec![0xc1, 0x93],
    });
    write_period_data(
        &storage,
        third_period,
        &third_pbft,
        std::slice::from_ref(&commission_claim_tx.rlp),
    );
    let (_header_rlp, claim_receipts) = final_chain
        .finalize_block(third_pbft, vec![commission_claim_tx.clone()], vec![])
        .unwrap();
    let claim_tx_gas =
        expected_native_contract_tx_gas(&final_chain, third_period.into(), &commission_claim_tx);
    assert_eq!(
        receipt_fields(&claim_receipts[0]),
        (1, claim_tx_gas, claim_tx_gas)
    );
    let logs = receipt_logs(&claim_receipts[0]);
    assert_eq!(logs.len(), 1);
    assert_eq!(
        dpos_undelegations_count_for_validator(
            &final_chain.dpos_snapshot(third_period.into()).unwrap(),
            validator,
        ),
        1
    );
    assert!(!balance_of(&final_chain, DPOS_CONTRACT_ADDRESS).is_zero());

    let fourth_pbft = signed_pbft_block(&signing_key, fourth_period, 224);
    let confirm_tx = test_transaction(TestTransactionInput {
        hash_byte: 0x94,
        sender: validator,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 1,
        value: U256::zero(),
        gas_price: U256::zero(),
        gas_limit: 100_000,
        data: confirm_undelegate_input(validator),
        rlp: vec![0xc1, 0x94],
    });
    write_period_data(
        &storage,
        fourth_period,
        &fourth_pbft,
        std::slice::from_ref(&confirm_tx.rlp),
    );
    let (_header_rlp, confirm_receipts) = final_chain
        .finalize_block(fourth_pbft, vec![confirm_tx.clone()], vec![])
        .unwrap();
    let confirm_tx_gas =
        expected_native_contract_tx_gas(&final_chain, fourth_period.into(), &confirm_tx);
    assert_eq!(
        receipt_fields(&confirm_receipts[0]),
        (1, confirm_tx_gas, confirm_tx_gas)
    );
    assert!(
        !final_chain
            .dpos_snapshot(fourth_period.into())
            .unwrap()
            .total_stakes
            .contains_key(&validator)
    );

    drop(final_chain);
    drop(storage);
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        100_000.into(),
        0,
        vec![
            genesis_account(tx_sender, U256::from(1_000_000u64)),
            genesis_account(owner, U256::from(1_000_000u64)),
            genesis_account(validator, U256::from(1_000_000u64)),
        ],
        vec![genesis_validator_with_metadata(
            validator,
            U256::from(10_000u64),
            owner,
            0,
            "validator",
            "endpoint",
        )],
        genesis_dpos_config,
        rewards_config,
    )
    .unwrap();
    assert_eq!(final_chain.last_block_number().unwrap(), fourth_period);
    assert!(
        !final_chain
            .dpos_snapshot(fourth_period.into())
            .unwrap()
            .total_stakes
            .contains_key(&validator)
    );

    let fifth_pbft = signed_pbft_block(&signing_key, fifth_period, 225);
    let register_tx = test_transaction(TestTransactionInput {
        hash_byte: 0x95,
        sender: owner,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 1,
        value: U256::from(10_000u64),
        gas_price: U256::from(2u64),
        gas_limit: 200_000,
        data: register_validator_input(
            validator,
            &register_validator_proof(&signing_key, validator, None),
            [0xA5; 32],
            2_500,
            "validator",
            "endpoint",
        ),
        rlp: vec![0xc1, 0x95],
    });
    let register_gas =
        expected_native_contract_tx_gas(&final_chain, fifth_period.into(), &register_tx);
    write_period_data(
        &storage,
        fifth_period,
        &fifth_pbft,
        std::slice::from_ref(&register_tx.rlp),
    );
    let (_header_rlp, register_receipts) = final_chain
        .finalize_block(fifth_pbft, vec![register_tx], vec![])
        .unwrap();
    assert_eq!(
        receipt_fields(&register_receipts[0]),
        (1, register_gas, register_gas)
    );
    let register_logs = receipt_logs(&register_receipts[0]);
    assert_eq!(register_logs.len(), 2);
    let snapshot = final_chain.dpos_snapshot(fifth_period.into()).unwrap();
    assert!(snapshot.total_stakes.contains_key(&validator));
    assert!(
        !snapshot
            .redelegate_same_validator_corruption
            .contains(&validator)
    );
    assert_eq!(
        u256_from_big_endian(
            &snapshot
                .total_stakes
                .get(&validator)
                .expect("validator not re-registered")
                .to_snapshot_bytes(),
        ),
        U256::from(10_000u64)
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalize_block_supports_same_block_register_followed_by_claim_all_rewards_gas_snapshot() {
    let path = temp_db_path("finalize-dpos-claim-all-same-block-register");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let owner = [0x88; 20];
    let validator_signing_key = SigningKey::from_slice(&[0x71; 32]).unwrap();
    let validator = {
        let validator = address_from_signing_key(&validator_signing_key);
        let mut bytes = [0u8; 20];
        bytes.copy_from_slice(validator.as_bytes());
        bytes
    };
    let signing_key = SigningKey::from_slice(&[21u8; 32]).unwrap();
    let period = 1u64;
    let pbft_block = signed_pbft_block(&signing_key, period, 206);
    let registration_input = register_validator_input(
        validator,
        &register_validator_proof(&validator_signing_key, validator, None),
        [0xC1; 32],
        10,
        "validator",
        "endpoint",
    );
    let register_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xD1,
        sender: owner,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 0,
        value: U256::from(5_000u64),
        gas_price: U256::zero(),
        gas_limit: 150_000,
        data: registration_input,
        rlp: vec![0xc1, 0xD1],
    });
    let claim_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xD2,
        sender: owner,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 1,
        value: U256::zero(),
        gas_price: U256::zero(),
        gas_limit: 100_000,
        data: claim_all_rewards_input(),
        rlp: vec![0xc1, 0xD2],
    });
    write_period_data(
        &storage,
        period,
        &pbft_block,
        &[register_tx.rlp.clone(), claim_tx.rlp.clone()],
    );

    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        200_000.into(),
        0,
        vec![genesis_account(owner, U256::from(1_000_000u64))],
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
        FinalChainRewardsConfig {
            committee_size: 100,
            magnolia_period: 0.into(),
            aspen_part_one_period: u64::MAX.into(),
            aspen_part_two_period: u64::MAX.into(),
            max_block_author_reward_percent: 0,
            dag_proposers_reward_percent: 100,
            yield_percentage: 20,
            dpos_blocks_per_year: 10,
            rewards_distribution_frequency: vec![(0.into(), 1)],
            fix_claim_all_block_num: u64::MAX.into(),
            ..Default::default()
        },
    )
    .unwrap();

    let (_header_rlp, receipts) = final_chain
        .finalize_block(
            pbft_block,
            vec![register_tx.clone(), claim_tx.clone()],
            vec![],
        )
        .unwrap();
    let register_gas = expected_native_contract_tx_gas(&final_chain, period.into(), &register_tx);
    let claim_gas = intrinsic_gas(&claim_tx.data, false).unwrap()
        + DPOS_CLAIM_REWARDS_GAS
        + DPOS_BATCH_GET_REWARDS_GAS;
    assert_eq!(
        receipt_fields(&receipts[0]),
        (1, register_gas, register_gas)
    );
    assert_eq!(
        receipt_fields(&receipts[1]),
        (1, claim_gas, register_gas + claim_gas)
    );
    assert_eq!(
        claim_gas,
        intrinsic_gas(&claim_tx.data, false).unwrap() + 45_000
    );
    let snapshot = final_chain.dpos_snapshot(period.into()).unwrap();
    assert_eq!(
        u256_from_big_endian(
            &snapshot
                .total_stakes
                .get(&validator)
                .expect("registered validator should exist")
                .to_snapshot_bytes()
        ),
        U256::from(5_000u64)
    );
    assert!(
        snapshot
            .delegator_validators
            .get(&owner)
            .expect("new owner should be registered as delegator")
            .contains(&validator)
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}
