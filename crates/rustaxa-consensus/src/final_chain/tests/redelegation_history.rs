use super::*;

#[test]
fn decode_dpos_snapshot_rlp_preserves_redelegate_same_validator_corruption_marker() {
    let mut snapshot = sample_dpos_snapshot_with_undelegations();
    snapshot
        .redelegate_same_validator_corruption
        .insert([0x22; 20]);
    let encoded_snapshot = encode_dpos_snapshot_rlp(&snapshot).unwrap();
    let decoded_snapshot = decode_dpos_snapshot_rlp(&encoded_snapshot).unwrap();
    assert!(decoded_snapshot.redelegate_same_validator_history_complete);
    assert!(
        decoded_snapshot
            .redelegate_same_validator_corruption
            .contains(&[0x22; 20])
    );
    assert_eq!(
        decoded_snapshot.delegator_rewards,
        snapshot.delegator_rewards
    );
}

#[test]
fn apply_dpos_redelegate_rejects_markerless_principal_exceeding_validator_stake() {
    let path = temp_db_path("dpos-redelegate-principal-exceeds-stake");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let final_chain = FinalChain::new_with_rewards_config(
        storage,
        0.into(),
        0,
        vec![],
        vec![],
        GenesisDposConfig::default(),
        FinalChainRewardsConfig {
            fix_redelegate_block_num: 10.into(),
            ..Default::default()
        },
    )
    .unwrap();
    let delegator = [0x11; 20];
    let validator = [0x22; 20];
    let mut snapshot = sample_dpos_snapshot_with_undelegations();
    snapshot
        .total_stakes
        .insert(validator, stored_amount(U256::from(5_000u64)));
    assert!(snapshot.redelegate_same_validator_history_complete);
    assert!(snapshot.redelegate_same_validator_corruption.is_empty());
    let mut accounts = final_chain.current_account_snapshot().unwrap();
    let snapshot_before = snapshot.clone();
    let accounts_before = accounts.clone();

    let err = final_chain
        .apply_dpos_redelegate(
            &mut snapshot,
            &mut accounts,
            delegator,
            validator,
            validator,
            u256_to_big_endian(U256::zero()),
            1u64.into(),
        )
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("cannot replay repeated reward-bearing same-validator redelegation")
    );
    assert_eq!(snapshot, snapshot_before);
    assert_eq!(accounts, accounts_before);

    drop(final_chain);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn apply_dpos_redelegate_marks_pre_fix_zero_amount_same_validator_and_blocks_repeat() {
    let path = temp_db_path("dpos-redelegate-pre-fix-zero-amount-marker");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        0.into(),
        0,
        vec![genesis_account(DPOS_CONTRACT_ADDRESS, U256::from(1_000u64))],
        vec![],
        GenesisDposConfig {
            eligibility_balance_threshold: DposTokenAmount::from(U256::zero()),
            vote_eligibility_balance_step: DposTokenAmount::from(U256::from(10_000u64)),
            validator_maximum_stake: DposTokenAmount::from(U256::from(10_000u64)),
            ..Default::default()
        },
        FinalChainRewardsConfig {
            fix_redelegate_block_num: 10.into(),
            ..Default::default()
        },
    )
    .unwrap();
    let delegator = [0x11; 20];
    let validator = [0x22; 20];
    let mut snapshot = sample_dpos_snapshot_with_undelegations();
    snapshot.vote_counts.insert(validator, 1);
    snapshot.total_vote_count = 1;
    snapshot
        .delegation_reward_cursors
        .get_mut(&validator)
        .expect("missing validator reward cursors")
        .insert(delegator, u256_to_big_endian(U256::from(30_000u64)).into());
    let head = snapshot
        .reward_reference_graph
        .read_validator_head(&validator)
        .unwrap();
    snapshot
        .reward_reference_graph
        .write_cursor(validator, delegator, head)
        .unwrap();
    let mut accounts = final_chain.current_account_snapshot().unwrap();
    final_chain
        .apply_dpos_redelegate(
            &mut snapshot,
            &mut accounts,
            delegator,
            validator,
            validator,
            u256_to_big_endian(U256::zero()),
            1u64.into(),
        )
        .unwrap();
    assert!(
        snapshot
            .redelegate_same_validator_corruption
            .contains(&validator)
    );
    let snapshot_before_repeat = snapshot.clone();
    let accounts_before_repeat = accounts.clone();

    let err = final_chain
        .apply_dpos_redelegate(
            &mut snapshot,
            &mut accounts,
            delegator,
            validator,
            validator,
            u256_to_big_endian(U256::zero()),
            1u64.into(),
        )
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("cannot replay repeated reward-bearing same-validator redelegation")
    );
    assert_eq!(snapshot, snapshot_before_repeat);
    assert_eq!(accounts, accounts_before_repeat);

    drop(final_chain);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn apply_dpos_redelegate_allows_pre_fix_same_validator_without_reward_pool() {
    let path = temp_db_path("dpos-redelegate-pre-fix-without-reward-pool");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        0.into(),
        0,
        vec![],
        vec![],
        GenesisDposConfig {
            eligibility_balance_threshold: DposTokenAmount::from(U256::zero()),
            vote_eligibility_balance_step: DposTokenAmount::from(U256::from(10_000u64)),
            validator_maximum_stake: DposTokenAmount::zero(),
            ..Default::default()
        },
        FinalChainRewardsConfig {
            fix_redelegate_block_num: 10.into(),
            ..Default::default()
        },
    )
    .unwrap();
    let delegator = [0x11; 20];
    let validator = [0x22; 20];
    let mut snapshot = sample_dpos_snapshot_with_undelegations();
    snapshot.vote_counts.insert(validator, 1);
    snapshot.total_vote_count = 1;
    snapshot.delegator_rewards.remove(&validator);
    snapshot
        .delegation_reward_cursors
        .get_mut(&validator)
        .expect("missing validator reward cursors")
        .insert(delegator, u256_to_big_endian(U256::from(30_000u64)).into());
    let head = snapshot
        .reward_reference_graph
        .read_validator_head(&validator)
        .unwrap();
    snapshot
        .reward_reference_graph
        .write_cursor(validator, delegator, head)
        .unwrap();
    snapshot.reward_reference_graph.next_block(2).unwrap();
    let mut accounts = final_chain.current_account_snapshot().unwrap();
    let outcome = final_chain
        .apply_dpos_redelegate(
            &mut snapshot,
            &mut accounts,
            delegator,
            validator,
            validator,
            u256_to_big_endian(U256::from(1_000u64)),
            2.into(),
        )
        .unwrap();
    assert_eq!(outcome.status_code, 1);
    let current_key = NodeKey {
        validator,
        block: 2,
    };
    assert_eq!(
        snapshot
            .reward_reference_graph
            .load_node(&current_key)
            .unwrap()
            .count,
        3
    );
    assert!(
        snapshot
            .redelegate_same_validator_corruption
            .contains(&validator)
    );
    let repeated_outcome = final_chain
        .apply_dpos_redelegate(
            &mut snapshot,
            &mut accounts,
            delegator,
            validator,
            validator,
            u256_to_big_endian(U256::from(1_000u64)),
            2.into(),
        )
        .unwrap();
    assert_eq!(repeated_outcome.status_code, 1);
    assert_eq!(
        snapshot
            .reward_reference_graph
            .load_node(&current_key)
            .unwrap()
            .count,
        5
    );

    drop(final_chain);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn apply_dpos_redelegate_repeated_full_restores_loaded_graph_node() {
    let path = temp_db_path("dpos-redelegate-pre-fix-repeated-full");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let final_chain = FinalChain::new_with_rewards_config(
        storage,
        0.into(),
        0,
        vec![],
        vec![],
        GenesisDposConfig {
            eligibility_balance_threshold: DposTokenAmount::zero(),
            vote_eligibility_balance_step: DposTokenAmount::zero(),
            validator_maximum_stake: DposTokenAmount::zero(),
            ..Default::default()
        },
        FinalChainRewardsConfig {
            fix_redelegate_block_num: 10.into(),
            ..Default::default()
        },
    )
    .unwrap();
    let delegator = [0x11; 20];
    let validator = [0x22; 20];
    let mut snapshot = sample_dpos_snapshot_with_undelegations();
    snapshot.delegator_rewards.remove(&validator);
    let initial_vote = dpos_vote_count(
        &snapshot
            .total_stakes
            .get(&validator)
            .unwrap()
            .to_snapshot_bytes(),
        final_chain.dpos_eligibility_balance_threshold,
        final_chain.dpos_vote_eligibility_balance_step,
        final_chain.dpos_validator_maximum_stake,
    )
    .unwrap();
    snapshot.vote_counts.insert(validator, initial_vote);
    snapshot.total_vote_count = initial_vote;
    let head = snapshot
        .reward_reference_graph
        .read_validator_head(&validator)
        .unwrap();
    snapshot
        .reward_reference_graph
        .write_cursor(validator, delegator, head)
        .unwrap();
    snapshot.reward_reference_graph.next_block(2).unwrap();
    let mut accounts = final_chain.current_account_snapshot().unwrap();

    for expected_count in [2, 3] {
        let outcome = final_chain
            .apply_dpos_redelegate(
                &mut snapshot,
                &mut accounts,
                delegator,
                validator,
                validator,
                u256_to_big_endian(U256::from(10_000u64)),
                2.into(),
            )
            .unwrap();
        assert_eq!(outcome.status_code, 1);
        assert_eq!(
            snapshot
                .reward_reference_graph
                .load_node(&NodeKey {
                    validator,
                    block: 2,
                })
                .unwrap()
                .count,
            expected_count
        );
    }

    drop(final_chain);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalize_block_supports_redelegate_action() {
    let path = temp_db_path("finalize-dpos-redelegate");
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
    let owner = first_validator;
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

    let mut txs = Vec::new();
    let tx_rlps = [vec![0xc1, 0xa1], vec![0xc1, 0xa2], vec![0xc1, 0xa3]];
    let register_input = register_validator_input(
        first_validator,
        &first_validator_proof,
        [0xA5; 32],
        10,
        "first",
        "endpoint",
    );
    txs.push(test_transaction(TestTransactionInput {
        hash_byte: 0xB0,
        sender: owner,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 0,
        value: U256::from(10_000u64),
        gas_price: U256::from(2u64),
        gas_limit: 150_000,
        data: register_input,
        rlp: tx_rlps[0].clone(),
    }));
    txs.push(test_transaction(TestTransactionInput {
        hash_byte: 0xB1,
        sender: owner,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 1,
        value: U256::from(2_000u64),
        gas_price: U256::from(2u64),
        gas_limit: 150_000,
        data: register_validator_input(
            second_validator,
            &second_validator_proof,
            [0xA6; 32],
            10,
            "second",
            "endpoint",
        ),
        rlp: tx_rlps[1].clone(),
    }));
    txs.push(test_transaction(TestTransactionInput {
        hash_byte: 0xB2,
        sender: owner,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 2,
        value: U256::zero(),
        gas_price: U256::from(2u64),
        gas_limit: 150_000,
        data: redelegate_input(first_validator, second_validator, U256::from(3_000u64)),
        rlp: tx_rlps[2].clone(),
    }));

    write_period_data(
        &storage,
        period,
        &pbft_block,
        &[txs[0].rlp.clone(), txs[1].rlp.clone(), txs[2].rlp.clone()],
    );
    let final_chain = FinalChain::new(
        storage.clone(),
        400_000.into(),
        0,
        vec![genesis_account(owner, U256::from(2_000_000u64))],
        vec![],
        genesis_dpos_config,
    )
    .unwrap();

    let (_header_rlp, receipts) = final_chain.finalize_block(pbft_block, txs, vec![]).unwrap();

    assert_eq!(receipts.len(), 3);
    assert_eq!(
        final_chain
            .dpos_eligible_vote_count(period.into(), first_validator)
            .unwrap(),
        7
    );
    assert_eq!(
        final_chain
            .dpos_eligible_vote_count(period.into(), second_validator)
            .unwrap(),
        5
    );
    assert_eq!(
        final_chain
            .dpos_eligible_total_vote_count(period.into())
            .unwrap(),
        12
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}
