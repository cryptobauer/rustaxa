use super::*;

#[test]
fn finalize_block_fails_claim_rewards_then_allows_same_sender_transfer_success_and_restarts() {
    let path = temp_db_path("finalize-dpos-claim-rewards-missing-then-transfer");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let mut validator = [0u8; 20];
    validator[19] = 1;
    let sender = [0x80; 20];
    let recipient = [0x81; 20];
    let signing_key = SigningKey::from_slice(&[23u8; 32]).unwrap();
    let first_period = 1u64;
    let second_period = 2u64;
    let first_pbft = signed_pbft_block(&signing_key, first_period, 207);
    let second_pbft = signed_pbft_block(&signing_key, second_period, 208);
    write_period_data(&storage, first_period, &first_pbft, &[]);

    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        100_000.into(),
        0,
        vec![genesis_account(sender, U256::from(2_000_000u64))],
        vec![genesis_validator_with_metadata(
            validator,
            U256::from(10_000u64),
            [0x75; 20],
            2_500,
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
            committee_size: 100,
            magnolia_period: 0.into(),
            aspen_part_one_period: u64::MAX.into(),
            aspen_part_two_period: u64::MAX.into(),
            max_block_author_reward_percent: 0,
            dag_proposers_reward_percent: 100,
            yield_percentage: 20,
            dpos_blocks_per_year: 10,
            rewards_distribution_frequency: vec![(10_000u64.into(), 1)],
            ..Default::default()
        },
    )
    .unwrap();

    let _ = final_chain
        .finalize_block(first_pbft, vec![], vec![])
        .unwrap();
    let gas_price = U256::from(2u64);
    let sender_balance_before = balance_of(&final_chain, sender);
    let dpos_contract_balance_before = balance_of(&final_chain, DPOS_CONTRACT_ADDRESS);
    let snapshot_before = final_chain.dpos_snapshot(first_period.into()).unwrap();
    let transfer_value = U256::from(5_000u64);

    let failed_claim_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xE3,
        sender,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 0,
        value: U256::zero(),
        gas_price,
        gas_limit: 100_000,
        data: claim_rewards_input(validator),
        rlp: vec![0xc1, 0xe3],
    });
    let transfer_tx = test_transaction(TestTransactionInput {
        hash_byte: 0xE4,
        sender,
        receiver: Some(recipient),
        nonce: 1,
        value: transfer_value,
        gas_price,
        gas_limit: 100_000,
        data: vec![],
        rlp: vec![0xc1, 0xe4],
    });
    let failed_claim_gas =
        expected_native_contract_tx_gas(&final_chain, second_period.into(), &failed_claim_tx);
    assert_eq!(failed_claim_gas, 61_464);
    let transfer_gas = intrinsic_gas(&transfer_tx.data, false).unwrap();
    write_period_data(
        &storage,
        second_period,
        &second_pbft,
        &[failed_claim_tx.rlp.clone(), transfer_tx.rlp.clone()],
    );

    let (_header_rlp, receipts) = final_chain
        .finalize_block(
            second_pbft,
            vec![failed_claim_tx, transfer_tx.clone()],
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
    let expected_failed_receipt = receipts[0].clone();
    let expected_transfer_receipt = receipts[1].clone();
    assert_eq!(
        final_chain
            .transaction_receipt_rlp(second_period.into(), 0.into())
            .unwrap(),
        Some(expected_failed_receipt.clone())
    );
    assert_eq!(
        final_chain
            .transaction_receipt_rlp(second_period.into(), 1.into())
            .unwrap(),
        Some(expected_transfer_receipt.clone())
    );
    let header_rlp = final_chain
        .block_header(second_period.into())
        .unwrap()
        .expect("missing finalized claim-failure header");
    let header = Rlp::new(&header_rlp);
    assert_eq!(
        header.val_at::<u64>(9).unwrap(),
        failed_claim_gas + transfer_gas
    );
    assert_eq!(balance_of(&final_chain, recipient), transfer_value);
    assert_eq!(final_chain.account(sender).unwrap().unwrap().nonce, 2);
    let expected_sender_balance = sender_balance_before
        - U256::from(failed_claim_gas + transfer_gas) * gas_price
        - transfer_value;
    assert_eq!(balance_of(&final_chain, sender), expected_sender_balance);
    assert_eq!(
        balance_of(&final_chain, DPOS_CONTRACT_ADDRESS),
        dpos_contract_balance_before
    );
    let snapshot_after = final_chain.dpos_snapshot(second_period.into()).unwrap();
    assert_eq!(snapshot_after.total_stakes, snapshot_before.total_stakes);
    assert_eq!(
        snapshot_after.total_vote_count,
        snapshot_before.total_vote_count
    );
    assert_eq!(snapshot_after.delegations, snapshot_before.delegations);
    assert_eq!(
        snapshot_after.delegation_reward_cursors,
        snapshot_before.delegation_reward_cursors
    );
    assert_eq!(
        snapshot_after.delegator_rewards,
        snapshot_before.delegator_rewards
    );
    assert_eq!(
        snapshot_after.validator_reward_per_stake,
        snapshot_before.validator_reward_per_stake
    );

    drop(final_chain);
    drop(storage);

    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        100_000.into(),
        0,
        vec![genesis_account(sender, U256::from(2_000_000u64))],
        vec![genesis_validator_with_metadata(
            validator,
            U256::from(10_000u64),
            [0x75; 20],
            2_500,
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
            committee_size: 100,
            magnolia_period: 0.into(),
            aspen_part_one_period: u64::MAX.into(),
            aspen_part_two_period: u64::MAX.into(),
            max_block_author_reward_percent: 0,
            dag_proposers_reward_percent: 100,
            yield_percentage: 20,
            dpos_blocks_per_year: 10,
            rewards_distribution_frequency: vec![(10_000u64.into(), 1)],
            ..Default::default()
        },
    )
    .unwrap();

    assert_eq!(final_chain.last_block_number().unwrap(), second_period);
    assert_eq!(
        final_chain
            .transaction_receipt_rlp(second_period.into(), 0.into())
            .unwrap(),
        Some(expected_failed_receipt)
    );
    assert_eq!(
        final_chain
            .transaction_receipt_rlp(second_period.into(), 1.into())
            .unwrap(),
        Some(expected_transfer_receipt)
    );
    let header_rlp = final_chain
        .block_header(second_period.into())
        .unwrap()
        .expect("missing restarted claim-failure header");
    let header = Rlp::new(&header_rlp);
    assert_eq!(
        header.val_at::<u64>(9).unwrap(),
        failed_claim_gas + transfer_gas
    );
    assert_eq!(final_chain.account(sender).unwrap().unwrap().nonce, 2);
    assert_eq!(balance_of(&final_chain, sender), expected_sender_balance);
    assert_eq!(balance_of(&final_chain, recipient), transfer_value);
    assert_eq!(final_chain.account(recipient).unwrap().unwrap().nonce, 0);
    assert_eq!(
        balance_of(&final_chain, DPOS_CONTRACT_ADDRESS),
        dpos_contract_balance_before
    );
    let snapshot_reloaded = final_chain.dpos_snapshot(second_period.into()).unwrap();
    assert_eq!(snapshot_reloaded.total_stakes, snapshot_after.total_stakes);
    assert_eq!(
        snapshot_reloaded.total_vote_count,
        snapshot_after.total_vote_count
    );
    assert_eq!(snapshot_reloaded.delegations, snapshot_after.delegations);
    assert_eq!(
        snapshot_reloaded.delegation_reward_cursors,
        snapshot_after.delegation_reward_cursors
    );
    assert_eq!(
        snapshot_reloaded.delegator_rewards,
        snapshot_after.delegator_rewards
    );
    assert_eq!(
        snapshot_reloaded.validator_reward_per_stake,
        snapshot_after.validator_reward_per_stake
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn dpos_claim_checkpoint_preserves_other_delegator_rewards() {
    let path = temp_db_path("dpos-claim-preserves-other-delegator-rewards");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let validator = [0x76; 20];
    let delegator = [0x77; 20];
    let final_chain = FinalChain::new(
        storage.clone(),
        100_000.into(),
        0,
        vec![],
        vec![genesis_validator(validator, U256::from(10_000u64))],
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
    let mut snapshot = final_chain
        .dpos_snapshot_at_finalized_block(0.into())
        .unwrap();
    snapshot
        .delegations
        .entry(validator)
        .or_default()
        .insert(delegator, stored_amount(U256::from(10_000u64)));
    add_delegator_validator(&mut snapshot.delegator_validators, delegator, validator);
    snapshot
        .delegation_reward_cursors
        .entry(validator)
        .or_default()
        .insert(delegator, StoredDposRewardIndex::default());
    snapshot
        .delegator_rewards
        .insert(validator, stored_amount(U256::from(150u64)));
    snapshot
        .total_stakes
        .insert(validator, stored_amount(U256::from(20_000u64)));

    let mut accounts = HashMap::new();
    accounts.insert(
        DPOS_CONTRACT_ADDRESS,
        Account {
            balance: rustaxa_types::FinalChainAccountBalance::new_account(U256::from(150u64)),
            ..empty_account()
        },
    );

    let head = snapshot
        .reward_reference_graph
        .read_validator_head(&validator)
        .unwrap();
    snapshot
        .reward_reference_graph
        .write_or_create_cursor(validator, delegator, head)
        .unwrap();
    snapshot.reward_reference_graph.next_block(1).unwrap();

    final_chain
        .apply_dpos_delegator_reward_claim(&mut snapshot, &mut accounts, validator, validator)
        .unwrap();
    assert_eq!(
        snapshot
            .reward_reference_graph
            .read_validator_head(&validator)
            .unwrap(),
        1
    );
    assert_eq!(
        snapshot
            .reward_reference_graph
            .read_cursor(&validator, &validator)
            .unwrap(),
        1
    );
    assert_eq!(
        snapshot
            .reward_reference_graph
            .read_cursor(&validator, &delegator)
            .unwrap(),
        0
    );
    final_chain
        .apply_dpos_delegator_reward_claim(&mut snapshot, &mut accounts, validator, delegator)
        .unwrap();
    assert_eq!(
        snapshot
            .reward_reference_graph
            .read_cursor(&validator, &delegator)
            .unwrap(),
        1
    );
    assert_eq!(
        snapshot
            .reward_reference_graph
            .load_node(&NodeKey {
                validator,
                block: 1,
            })
            .unwrap()
            .count,
        3
    );

    assert_eq!(
        (*accounts.get(&validator).unwrap().balance.as_u256()),
        U256::from(75u64)
    );
    assert_eq!(
        (*accounts.get(&delegator).unwrap().balance.as_u256()),
        U256::from(75u64)
    );
    assert_eq!(
        (*accounts
            .get(&DPOS_CONTRACT_ADDRESS)
            .unwrap()
            .balance
            .as_u256()),
        U256::zero()
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}
