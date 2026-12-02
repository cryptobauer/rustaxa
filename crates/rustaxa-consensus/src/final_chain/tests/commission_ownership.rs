use super::*;

#[test]
fn finalize_block_supports_claim_commission_v2_confirm_nonzero_commission_then_claim_deletes() {
    let path = temp_db_path("finalize-dpos-claim-commission-v2-confirm-then-claim-delete");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let signing_key = SigningKey::from_slice(&[55u8; 32]).unwrap();
    let validator: [u8; 20] = address_from_signing_key(&signing_key).into();
    let owner = [0x40; 20];
    let sender = [0x41; 20];
    let first_period = 1u64;
    let second_period = 2u64;
    let third_period = 3u64;
    let fourth_period = 4u64;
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
        dpos_delegation_locking_period: 0,
        aspen_part_one_period: u64::MAX.into(),
        rewards_distribution_frequency: vec![(0.into(), 1)],
        ..Default::default()
    };

    let first_pbft = signed_pbft_block(&signing_key, first_period, 231);
    let first_transaction = test_transaction(TestTransactionInput {
        hash_byte: 0xB1,
        sender,
        receiver: Some(owner),
        nonce: 0,
        value: U256::from(1u64),
        gas_price: U256::from(2u64),
        gas_limit: 50_000,
        data: vec![],
        rlp: vec![0xc1, 0xB1],
    });
    write_period_data(
        &storage,
        first_period,
        &first_pbft,
        std::slice::from_ref(&first_transaction.rlp),
    );
    let final_chain = FinalChain::new_with_rewards_config_and_ficus_activation(
        storage.clone(),
        100_000.into(),
        0,
        FinalChainGenesisAllocation {
            accounts: vec![
                genesis_account(sender, U256::from(1_000_000u64)),
                genesis_account(owner, U256::from(1_000_000u64)),
                genesis_account(validator, U256::from(1_000_000u64)),
            ],
            validators: vec![genesis_validator_with_metadata(
                validator,
                U256::from(10_000u64),
                owner,
                0,
                "validator",
                "endpoint",
            )],
        },
        genesis_dpos_config,
        rewards_config,
        FinalChainBlockNumber::GENESIS,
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

    let second_pbft = signed_pbft_block(&signing_key, second_period, 232);
    let undelegate_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xB2,
        sender: validator,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 0,
        value: U256::zero(),
        gas_price: U256::zero(),
        gas_limit: 100_000,
        data: undelegate_v2_input(validator, U256::from(10_000u64)),
        rlp: vec![0xc1, 0xB2],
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
    assert_eq!(undelegate_receipts.len(), 1);
    let undelegate_gas =
        expected_native_contract_tx_gas(&final_chain, second_period.into(), &undelegate_tx);
    let undelegate_fields = receipt_fields(&undelegate_receipts[0]);
    assert_eq!(undelegate_fields, (1, undelegate_gas, undelegate_gas));

    let third_pbft = signed_pbft_block(&signing_key, third_period, 233);
    let confirm_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xB3,
        sender: validator,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 1,
        value: U256::zero(),
        gas_price: U256::zero(),
        gas_limit: 100_000,
        data: confirm_undelegate_v2_input(validator, 1),
        rlp: vec![0xc1, 0xB3],
    });
    write_period_data(
        &storage,
        third_period,
        &third_pbft,
        std::slice::from_ref(&confirm_tx.rlp),
    );
    let (_header_rlp, confirm_receipts) = final_chain
        .finalize_block(third_pbft, vec![confirm_tx.clone()], vec![])
        .unwrap();
    let confirm_gas =
        expected_native_contract_tx_gas(&final_chain, third_period.into(), &confirm_tx);
    assert_eq!(
        receipt_fields(&confirm_receipts[0]),
        (1, confirm_gas, confirm_gas)
    );
    assert!(
        final_chain
            .dpos_snapshot(third_period.into())
            .unwrap()
            .total_stakes
            .contains_key(&validator)
    );
    assert_eq!(
        final_chain
            .dpos_snapshot(third_period.into())
            .unwrap()
            .commission_rewards
            .get(&validator)
            .map(|reward| reward.as_u256())
            .unwrap_or_default(),
        U256::from(VALUE_TRANSFER_GAS * 2)
    );

    let fourth_pbft = signed_pbft_block(&signing_key, fourth_period, 234);
    let claim_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xB4,
        sender: owner,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 0,
        value: U256::zero(),
        gas_price: U256::zero(),
        gas_limit: 100_000,
        data: claim_commission_rewards_input(validator),
        rlp: vec![0xc1, 0xB4],
    });
    write_period_data(
        &storage,
        fourth_period,
        &fourth_pbft,
        std::slice::from_ref(&claim_tx.rlp),
    );
    let (_header_rlp, claim_receipts) = final_chain
        .finalize_block(fourth_pbft, vec![claim_tx.clone()], vec![])
        .unwrap();
    let claim_gas = expected_native_contract_tx_gas(&final_chain, fourth_period.into(), &claim_tx);
    assert_eq!(
        receipt_fields(&claim_receipts[0]),
        (1, claim_gas, claim_gas)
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
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalize_block_fails_claim_commission_wrong_owner_status_zero_and_continues_same_sender() {
    let path = temp_db_path("finalize-dpos-claim-commission-wrong-owner-continues");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let validator: [u8; 20] = [0xB0; 20];
    let owner = [0xB1; 20];
    let wrong_owner = [0xB2; 20];
    let sender = [0xB3; 20];
    let recipient = [0xB4; 20];
    let signing_key = SigningKey::from_slice(&[56u8; 32]).unwrap();
    let first_period = 1u64;
    let second_period = 2u64;
    let first_pbft = signed_pbft_block(&signing_key, first_period, 241);
    let transaction = test_transaction(TestTransactionInput {
        hash_byte: 0xC1,
        sender,
        receiver: Some(recipient),
        nonce: 0,
        value: U256::from(1u64),
        gas_price: U256::from(2u64),
        gas_limit: 50_000,
        data: vec![],
        rlp: vec![0xc1, 0xC1],
    });
    write_period_data(
        &storage,
        first_period,
        &first_pbft,
        std::slice::from_ref(&transaction.rlp),
    );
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
        vec![
            genesis_account(sender, U256::from(1_000_000u64)),
            genesis_account(wrong_owner, U256::from(1_000_000u64)),
            genesis_account(owner, U256::from(1_000_000u64)),
        ],
        vec![genesis_validator_with_metadata(
            validator,
            U256::from(10_000u64),
            owner,
            0,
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
        rewards_config,
    )
    .unwrap();

    final_chain
        .finalize_block(first_pbft, vec![transaction], vec![])
        .unwrap();

    let second_pbft = signed_pbft_block(&signing_key, second_period, 242);
    let failed_claim_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xC2,
        sender: wrong_owner,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 0,
        value: U256::zero(),
        gas_price: U256::from(1u64),
        gas_limit: 100_000,
        data: claim_commission_rewards_input(validator),
        rlp: vec![0xc1, 0xC2],
    });
    let transfer_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xC3,
        sender: wrong_owner,
        receiver: Some(recipient),
        nonce: 1,
        value: U256::from(5_000u64),
        gas_price: U256::from(1u64),
        gas_limit: intrinsic_gas(&[], false).unwrap(),
        data: vec![],
        rlp: vec![0xc1, 0xC3],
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

    let mut snapshot_before = final_chain
        .dpos_snapshot((second_period.saturating_sub(1)).into())
        .unwrap();
    snapshot_before
        .reward_reference_graph
        .next_block(second_period)
        .unwrap();
    let contract_balance_before = balance_of(&final_chain, DPOS_CONTRACT_ADDRESS);
    let owner_balance_before = balance_of(&final_chain, wrong_owner);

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
    assert_eq!(
        balance_of(&final_chain, DPOS_CONTRACT_ADDRESS),
        contract_balance_before
    );
    assert_eq!(
        *final_chain
            .account(wrong_owner)
            .unwrap()
            .unwrap()
            .balance
            .as_u256(),
        owner_balance_before - U256::from(failed_claim_gas + transfer_gas) - U256::from(5_000u64)
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn apply_dpos_commission_reward_claim_wrong_owner_precedes_missing_stake_row_check() {
    let path = temp_db_path("finalize-dpos-claim-commission-orphan-stake-ordered-owner");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let owner = [0xD1; 20];
    let wrong_owner = [0xD2; 20];
    let validator = [0xD3; 20];
    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        100_000.into(),
        0,
        vec![genesis_account(owner, U256::from(1_000_000u64))],
        vec![genesis_validator_with_metadata(
            validator,
            U256::from(10_000u64),
            owner,
            0,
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
        FinalChainRewardsConfig {
            magnolia_period: 10.into(),
            aspen_part_one_period: u64::MAX.into(),
            rewards_distribution_frequency: vec![(0.into(), 1)],
            ..Default::default()
        },
    )
    .unwrap();
    let mut snapshot = final_chain.dpos_snapshot(0.into()).unwrap();
    snapshot.total_stakes.remove(&validator);

    let mut accounts = HashMap::new();
    accounts.insert(DPOS_CONTRACT_ADDRESS, empty_account());

    let snapshot_before_wrong_owner = snapshot.clone();
    let accounts_before_wrong_owner = accounts.clone();
    let outcome = final_chain
        .apply_dpos_commission_reward_claim(
            &mut snapshot,
            &mut accounts,
            wrong_owner,
            validator,
            1.into(),
        )
        .unwrap();
    assert_eq!(outcome.status_code, 0);
    assert!(outcome.logs.is_empty());
    assert_eq!(
        outcome.contract_error,
        Some(DposContractError::WrongOwnerAcc)
    );
    assert_eq!(snapshot, snapshot_before_wrong_owner);
    assert_eq!(accounts, accounts_before_wrong_owner);

    let mut snapshot_without_metadata = snapshot.clone();
    snapshot_without_metadata
        .validator_metadata
        .remove(&validator);
    let snapshot_without_metadata_before = snapshot_without_metadata.clone();
    let accounts_before_missing_metadata = accounts.clone();
    let outcome = final_chain
        .apply_dpos_commission_reward_claim(
            &mut snapshot_without_metadata,
            &mut accounts,
            owner,
            validator,
            1.into(),
        )
        .unwrap();
    assert_eq!(outcome.status_code, 0);
    assert!(outcome.logs.is_empty());
    assert_eq!(
        outcome.contract_error,
        Some(DposContractError::WrongOwnerAcc)
    );
    assert_eq!(snapshot_without_metadata, snapshot_without_metadata_before);
    assert_eq!(accounts, accounts_before_missing_metadata);

    let error = final_chain
        .apply_dpos_commission_reward_claim(
            &mut snapshot,
            &mut accounts,
            owner,
            validator,
            1.into(),
        )
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("commission claim on missing validator stake row")
    );

    snapshot
        .total_stakes
        .insert(validator, stored_amount(U256::zero()));
    snapshot
        .commission_rewards
        .insert(validator, stored_amount(U256::zero()));
    let delegators = snapshot
        .delegations
        .remove(&validator)
        .unwrap_or_default()
        .into_keys()
        .collect::<Vec<_>>();
    snapshot.delegation_reward_cursors.remove(&validator);
    for delegator in delegators {
        remove_delegator_validator(&mut snapshot.delegator_validators, delegator, validator);
        snapshot
            .reward_reference_graph
            .delete_cursor(&validator, &delegator)
            .unwrap();
    }
    create_undelegation(
        &mut snapshot,
        owner,
        validator,
        stored_amount(U256::from(10_000u64)),
        2,
    )
    .unwrap();
    let outcome = final_chain
        .apply_dpos_commission_reward_claim(
            &mut snapshot,
            &mut accounts,
            owner,
            validator,
            1.into(),
        )
        .unwrap();
    assert_eq!(outcome.status_code, 1);
    assert!(!snapshot.validator_metadata.contains_key(&validator));
    assert!(find_undelegation(&snapshot, owner, validator).is_some());

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}
