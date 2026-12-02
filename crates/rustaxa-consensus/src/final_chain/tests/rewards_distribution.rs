use super::*;

#[test]
fn finalize_block_credits_pre_magnolia_fee_to_pbft_beneficiary_for_failed_contract_tx() {
    let path = temp_db_path("finalize-pre-magnolia-contract-failure-fee");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let period = 1u64;
    let validator = [0x43; 20];
    let owner = [0x44; 20];
    let sender = [0x45; 20];
    let signing_key = SigningKey::from_slice(&[13u8; 32]).unwrap();
    let pbft_block = signed_pbft_block(&signing_key, period, 91);
    let beneficiary: [u8; 20] = address_from_signing_key(&signing_key).into();
    let gas_price = U256::from(3u64);
    let transaction_rlp = vec![0xc1, 0x83];
    let transaction = test_transaction(TestTransactionInput {
        hash_byte: 0xF9,
        sender,
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        nonce: 0,
        value: U256::zero(),
        gas_price,
        gas_limit: 100_000,
        data: set_validator_info_input(validator, "pre magnolia", "contract fee failure"),
        rlp: transaction_rlp.clone(),
    });
    write_period_data(
        &storage,
        period,
        &pbft_block,
        std::slice::from_ref(&transaction_rlp),
    );
    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        200_000.into(),
        0,
        vec![genesis_account(sender, U256::from(1_000_000u64))],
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
            aspen_part_two_period: u64::MAX.into(),
            ..Default::default()
        },
    )
    .unwrap();

    let (_header_rlp, receipts) = final_chain
        .finalize_block(pbft_block, vec![transaction.clone()], vec![])
        .unwrap();
    let tx_gas = expected_native_contract_tx_gas(&final_chain, period.into(), &transaction);
    let tx_fee = U256::from(tx_gas) * gas_price;

    assert_eq!(receipt_fields(&receipts[0]), (0, tx_gas, tx_gas));
    assert_eq!(balance_of(&final_chain, beneficiary), tx_fee);
    assert_eq!(
        (*final_chain
            .account(sender)
            .unwrap()
            .unwrap()
            .balance
            .as_u256()),
        U256::from(1_000_000u64) - tx_fee
    );
    assert_eq!(
        balance_of(&final_chain, DPOS_CONTRACT_ADDRESS),
        U256::from(10_000u64)
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalize_block_records_dpos_fee_rewards_by_dag_author() {
    let path = temp_db_path("finalize-dpos-fee-rewards");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let period = 1u64;
    let sender = [0x21; 20];
    let receiver = [0x22; 20];
    let dag_author = [0x23; 20];
    let genesis_validator = genesis_validator(dag_author, U256::from(10_000u64));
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
    let signing_key = SigningKey::from_slice(&[12u8; 32]).unwrap();
    let beneficiary: [u8; 20] = address_from_signing_key(&signing_key).into();
    let pbft_block = signed_pbft_block(&signing_key, period, 121);
    let transaction_rlp = vec![0xc1, 0x85];
    let transaction = test_transaction(TestTransactionInput {
        hash_byte: 0xF6,
        sender,
        receiver: Some(receiver),
        nonce: 0,
        value: U256::from(1u64),
        gas_price: U256::from(2u64),
        gas_limit: 50_000,
        data: vec![],
        rlp: transaction_rlp.clone(),
    });
    write_period_data(
        &storage,
        period,
        &pbft_block,
        std::slice::from_ref(&transaction_rlp),
    );
    let final_chain = FinalChain::new(
        storage.clone(),
        100_000.into(),
        0,
        vec![genesis_account(sender, U256::from(1_000_000u64))],
        vec![genesis_validator.clone()],
        genesis_dpos_config.clone(),
    )
    .unwrap();

    let (_header_rlp, receipts) = final_chain
        .finalize_block(
            pbft_block,
            vec![transaction.clone()],
            vec![FinalizationDagBlock {
                author: dag_author,
                difficulty: 0,
                transaction_hashes: vec![transaction.hash],
            }],
        )
        .unwrap();

    assert_eq!(
        receipt_fields(&receipts[0]),
        (1, VALUE_TRANSFER_GAS, VALUE_TRANSFER_GAS)
    );
    assert_eq!(balance_of(&final_chain, beneficiary), U256::zero());
    let validator_info = final_chain
        .call(dpos_call_request(period, get_validator_input(dag_author)))
        .unwrap();
    assert_eq!(
        u256_from_big_endian(&validator_info.code_retval[64..96]),
        U256::from(VALUE_TRANSFER_GAS * 2)
    );
    assert_eq!(
        balance_of(&final_chain, DPOS_CONTRACT_ADDRESS),
        U256::from(10_000u64 + VALUE_TRANSFER_GAS * 2)
    );
    assert_eq!(
        final_chain
            .dpos_eligible_vote_count(period.into(), dag_author)
            .unwrap(),
        10
    );
    assert_eq!(
        final_chain
            .dpos_eligible_total_vote_count(period.into())
            .unwrap(),
        10
    );
    assert!(
        final_chain
            .dpos_is_eligible(period.into(), dag_author)
            .unwrap()
    );
    assert_eq!(
        final_chain
            .dpos_validators_total_stakes(period.into())
            .unwrap()
            .iter()
            .map(|stake| (stake.address, u256_from_big_endian(&stake.stake)))
            .collect::<Vec<_>>(),
        vec![(dag_author, U256::from(10_000u64))]
    );
    assert_eq!(
        final_chain
            .dpos_validators_eligible_vote_counts(period.into())
            .unwrap()
            .iter()
            .map(|vote_count| (vote_count.address, vote_count.vote_count))
            .collect::<Vec<_>>(),
        vec![(dag_author, 10)]
    );
    assert_eq!(
        storage
            .metadata()
            .status_field(StatusField::ExecutedBlkCount as u8)
            .unwrap(),
        1
    );
    assert_eq!(
        storage
            .metadata()
            .status_field(StatusField::ExecutedTrxCount as u8)
            .unwrap(),
        1
    );

    drop(final_chain);
    drop(storage);

    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let final_chain = FinalChain::new(
        storage.clone(),
        100_000.into(),
        0,
        vec![genesis_account(sender, U256::from(1_000_000u64))],
        vec![genesis_validator],
        genesis_dpos_config,
    )
    .unwrap();
    assert_eq!(
        final_chain
            .dpos_eligible_vote_count(period.into(), dag_author)
            .unwrap(),
        10
    );
    assert_eq!(
        final_chain
            .dpos_eligible_total_vote_count(period.into())
            .unwrap(),
        10
    );
    assert!(
        final_chain
            .dpos_is_eligible(period.into(), dag_author)
            .unwrap()
    );
    assert_eq!(
        final_chain
            .dpos_validators_total_stakes(period.into())
            .unwrap()
            .iter()
            .map(|stake| (stake.address, u256_from_big_endian(&stake.stake)))
            .collect::<Vec<_>>(),
        vec![(dag_author, U256::from(10_000u64))]
    );
    assert_eq!(
        final_chain
            .dpos_validators_eligible_vote_counts(period.into())
            .unwrap()
            .iter()
            .map(|vote_count| (vote_count.address, vote_count.vote_count))
            .collect::<Vec<_>>(),
        vec![(dag_author, 10)]
    );
    let facts = final_chain
        .dag_dpos_authorization_facts(period.into(), dag_author)
        .unwrap();
    assert_eq!(facts.sender_eligible_vote_count, 10);
    assert_eq!(facts.eligibility_status, DAG_VERIFY_DPOS_STATUS_ELIGIBLE);
    let validator_info = final_chain
        .call(dpos_call_request(period, get_validator_input(dag_author)))
        .unwrap();
    assert_eq!(
        u256_from_big_endian(&validator_info.code_retval[64..96]),
        U256::from(VALUE_TRANSFER_GAS * 2)
    );
    assert_eq!(
        balance_of(&final_chain, DPOS_CONTRACT_ADDRESS),
        U256::from(10_000u64 + VALUE_TRANSFER_GAS * 2)
    );
    assert!(
        final_chain
            .dpos_eligible_total_vote_count((period + 1).into())
            .unwrap_err()
            .to_string()
            .contains("snapshot for block 2")
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn dpos_reward_delta_application_only_grows_pool_without_checkpointing_graph() {
    let path = temp_db_path("dpos-reward-delta-does-not-checkpoint");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let validator = [0x78; 20];
    let final_chain = new_final_chain_with_dpos(
        storage,
        vec![genesis_validator(validator, U256::from(10_000u64))],
        U256::zero(),
        U256::from(1_000u64),
        U256::from(30_000u64),
    );
    let mut snapshot = final_chain
        .dpos_snapshot_at_finalized_block(0.into())
        .unwrap();
    let graph_before = snapshot.reward_reference_graph.clone();
    let supply_state_before = snapshot.aspen_supply_state.clone();

    final_chain
        .apply_dpos_reward_deltas(
            &mut snapshot,
            DposRewardDeltas {
                reward_row_writes: BTreeSet::new(),
                commission_rewards: BTreeMap::new(),
                delegator_rewards: BTreeMap::from([(
                    validator,
                    DposTokenAmount::from(U256::from(77u64)),
                )]),
            },
            supply_state_before,
        )
        .unwrap();

    assert_eq!(snapshot.reward_reference_graph, graph_before);
    assert_eq!(
        snapshot
            .delegator_rewards
            .get(&validator)
            .unwrap()
            .as_u256(),
        U256::from(77u64)
    );

    drop(final_chain);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalize_block_persists_and_reloads_rewards_stats_interval_cache() {
    let path = temp_db_path("finalize-rewards-stats-cache");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let sender = [0x24; 20];
    let receiver = [0x25; 20];
    let dag_author = [0x26; 20];
    let genesis_validator = genesis_validator(dag_author, U256::from(10_000u64));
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
        committee_size: 100,
        magnolia_period: 0.into(),
        aspen_part_one_period: u64::MAX.into(),
        rewards_distribution_frequency: vec![(0.into(), 2)],
        ..Default::default()
    };
    let signing_key = SigningKey::from_slice(&[14u8; 32]).unwrap();
    let period_one = 1u64;
    let period_two = 2u64;
    let gas_price = U256::from(2u64);
    let period_one_pbft = signed_pbft_block(&signing_key, period_one, 131);
    let period_one_rlp = vec![0xc1, 0x91];
    let period_one_transaction = test_transaction(TestTransactionInput {
        hash_byte: 0x91,
        sender,
        receiver: Some(receiver),
        nonce: 0,
        value: U256::from(1u64),
        gas_price,
        gas_limit: 50_000,
        data: vec![],
        rlp: period_one_rlp.clone(),
    });
    write_period_data(
        &storage,
        period_one,
        &period_one_pbft,
        std::slice::from_ref(&period_one_rlp),
    );
    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        100_000.into(),
        0,
        vec![genesis_account(sender, U256::from(1_000_000u64))],
        vec![genesis_validator.clone()],
        genesis_dpos_config.clone(),
        rewards_config.clone(),
    )
    .unwrap();

    final_chain
        .finalize_block(
            period_one_pbft,
            vec![period_one_transaction.clone()],
            vec![FinalizationDagBlock {
                author: dag_author,
                difficulty: 0,
                transaction_hashes: vec![period_one_transaction.hash],
            }],
        )
        .unwrap();
    assert_eq!(
        storage.metadata().block_rewards_stats_rlp().unwrap().len(),
        1
    );
    let validator_info = final_chain
        .call(dpos_call_request(
            period_one,
            get_validator_input(dag_author),
        ))
        .unwrap();
    assert_eq!(
        u256_from_big_endian(&validator_info.code_retval[64..96]),
        U256::zero()
    );
    assert_eq!(
        balance_of(&final_chain, DPOS_CONTRACT_ADDRESS),
        U256::from(10_000u64)
    );
    drop(final_chain);

    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        100_000.into(),
        0,
        vec![genesis_account(sender, U256::from(1_000_000u64))],
        vec![genesis_validator],
        genesis_dpos_config,
        rewards_config,
    )
    .unwrap();
    let period_two_pbft = signed_pbft_block(&signing_key, period_two, 132);
    let period_two_rlp = vec![0xc1, 0x92];
    let period_two_transaction = test_transaction(TestTransactionInput {
        hash_byte: 0x92,
        sender,
        receiver: Some(receiver),
        nonce: 1,
        value: U256::from(1u64),
        gas_price,
        gas_limit: 50_000,
        data: vec![],
        rlp: period_two_rlp.clone(),
    });
    write_period_data(
        &storage,
        period_two,
        &period_two_pbft,
        std::slice::from_ref(&period_two_rlp),
    );

    final_chain
        .finalize_block(
            period_two_pbft,
            vec![period_two_transaction.clone()],
            vec![FinalizationDagBlock {
                author: dag_author,
                difficulty: 0,
                transaction_hashes: vec![period_two_transaction.hash],
            }],
        )
        .unwrap();

    assert!(
        storage
            .metadata()
            .block_rewards_stats_rlp()
            .unwrap()
            .is_empty()
    );
    let validator_info = final_chain
        .call(dpos_call_request(
            period_two,
            get_validator_input(dag_author),
        ))
        .unwrap();
    assert_eq!(
        u256_from_big_endian(&validator_info.code_retval[64..96]),
        U256::from(VALUE_TRANSFER_GAS * 4)
    );
    assert_eq!(
        balance_of(&final_chain, DPOS_CONTRACT_ADDRESS),
        U256::from(10_000u64 + VALUE_TRANSFER_GAS * 4)
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}
