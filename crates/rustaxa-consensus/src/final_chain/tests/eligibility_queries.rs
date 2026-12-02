use super::*;

#[test]
fn genesis_dpos_vote_counts_are_derived_from_validator_stake() {
    let path = temp_db_path("genesis-dpos-votes");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let first_validator = [0x10; 20];
    let second_validator = [0x20; 20];
    let ineligible_validator = [0x30; 20];

    let final_chain = new_final_chain_with_dpos(
        storage.clone(),
        vec![
            genesis_validator(first_validator, U256::from(10_000u64)),
            genesis_validator(second_validator, U256::from(25_000u64)),
            genesis_validator(ineligible_validator, U256::from(999u64)),
        ],
        U256::from(1_000u64),
        U256::from(1_000u64),
        U256::from(30_000u64),
    );

    assert_eq!(
        final_chain
            .dpos_eligible_vote_count(0.into(), first_validator)
            .unwrap(),
        10
    );
    assert_eq!(
        final_chain
            .dpos_eligible_vote_count(0.into(), second_validator)
            .unwrap(),
        25
    );
    assert_eq!(
        final_chain
            .dpos_eligible_vote_count(0.into(), ineligible_validator)
            .unwrap(),
        0
    );
    assert_eq!(
        final_chain
            .dpos_eligible_total_vote_count(0.into())
            .unwrap(),
        35
    );
    assert!(
        final_chain
            .dpos_is_eligible(0.into(), first_validator)
            .unwrap()
    );
    assert!(
        !final_chain
            .dpos_is_eligible(0.into(), ineligible_validator)
            .unwrap()
    );
    assert!(!final_chain.dpos_is_eligible(0.into(), [0xFF; 20]).unwrap());
    assert_eq!(
        final_chain
            .dpos_validators_total_stakes(0.into())
            .unwrap()
            .into_iter()
            .map(|stake| (stake.address, u256_from_big_endian(&stake.stake)))
            .collect::<Vec<_>>(),
        vec![
            (first_validator, U256::from(10_000u64)),
            (second_validator, U256::from(25_000u64)),
            (ineligible_validator, U256::from(999u64)),
        ]
    );
    assert_eq!(
        final_chain
            .dpos_validators_eligible_vote_counts(0.into())
            .unwrap()
            .into_iter()
            .map(|vote_count| (vote_count.address, vote_count.vote_count))
            .collect::<Vec<_>>(),
        vec![(first_validator, 10), (second_validator, 25)]
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn pbft_vrf_key_fallback_reads_ready_next_delayed_snapshot() {
    let path = temp_db_path("pbft-vrf-key-ready-next-fallback");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let validator = [0x17; 20];
    let expected_key = [0x91; 32];
    let mut final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        1_000_000.into(),
        0,
        vec![],
        vec![genesis_validator(validator, U256::from(1_000u64))],
        GenesisDposConfig {
            eligibility_balance_threshold: DposTokenAmount::from(U256::from(1_000u64)),
            vote_eligibility_balance_step: DposTokenAmount::from(U256::from(1_000u64)),
            validator_maximum_stake: DposTokenAmount::from(U256::from(10_000u64)),
            delegation_delay: 1,
            ..Default::default()
        },
        FinalChainRewardsConfig::default(),
    )
    .unwrap();

    final_chain.genesis_vrf_keys.remove(&validator);
    let mut next_snapshot = {
        let mut snapshots = final_chain.dpos_snapshots.lock().unwrap();
        let exact_snapshot = snapshots.get_mut(&0.into()).unwrap();
        exact_snapshot.vrf_keys.remove(&validator);
        exact_snapshot.clone()
    };
    next_snapshot.vrf_keys.insert(validator, expected_key);
    final_chain
        .dpos_snapshots
        .lock()
        .unwrap()
        .insert(1.into(), next_snapshot);
    let mut batch = storage.create_write_batch();
    storage
        .batch_put_raw(
            &mut batch,
            Column::FinalChainMeta,
            &FinalChain::DB_META_LAST_NUMBER.to_le_bytes(),
            &1u64.to_le_bytes(),
        )
        .unwrap();
    storage.commit_write_batch_with_sync(batch, false).unwrap();

    assert_eq!(final_chain.last_block_number().unwrap(), 1);
    assert_eq!(
        final_chain
            .pbft_vrf_key_with_fallback(1, validator)
            .unwrap(),
        Some(expected_key)
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn native_eligibility_reads_preserve_value_failure_and_nonce_boundaries() {
    let pre_path = temp_db_path("native-eligibility-read-pre-cornus");
    let pre_storage = Arc::new(Storage::new(Config::new(pre_path.clone())).unwrap());
    let sender = [0x21; 20];
    let validator = [0x22; 20];
    let initial_balance = U256::from(1_000_000u64);
    let initial_dpos_balance = U256::from(10_000u64);
    let dpos_config = GenesisDposConfig {
        eligibility_balance_threshold: DposTokenAmount::from(U256::from(1_000u64)),
        vote_eligibility_balance_step: DposTokenAmount::from(U256::from(1_000u64)),
        validator_maximum_stake: DposTokenAmount::from(U256::from(30_000u64)),
        ..Default::default()
    };
    let pre_chain = FinalChain::new_with_rewards_config(
        pre_storage.clone(),
        1_000_000.into(),
        0,
        vec![genesis_account(sender, initial_balance)],
        vec![genesis_validator(validator, initial_dpos_balance)],
        dpos_config.clone(),
        FinalChainRewardsConfig {
            cornus_period: 2.into(),
            ..Default::default()
        },
    )
    .unwrap();

    let valid_total_input = DPOS_GET_TOTAL_ELIGIBLE_VOTES_SELECTOR.to_vec();
    let malformed_input = DPOS_IS_VALIDATOR_ELIGIBLE_SELECTOR.to_vec();
    let unknown_input = vec![0xde, 0xad, 0xbe, 0xef];
    let valid_validator_input =
        dpos_eligibility_address_input(DPOS_GET_VALIDATOR_ELIGIBLE_VOTES_SELECTOR, validator);
    let intrinsic_oog_limit = intrinsic_gas(&valid_validator_input, false).unwrap() - 1;
    let action_oog_limit = intrinsic_gas(&valid_validator_input, false).unwrap();
    let pre_transactions = vec![
        test_transaction(TestTransactionInput {
            hash_byte: 0x31,
            sender,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 0,
            value: U256::from(7u64),
            gas_price: U256::one(),
            gas_limit: 100_000,
            data: valid_total_input.clone(),
            rlp: vec![0xc1, 0x31],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0x32,
            sender,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 1,
            value: U256::from(9u64),
            gas_price: U256::one(),
            gas_limit: 100_000,
            data: malformed_input,
            rlp: vec![0xc1, 0x32],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0x33,
            sender,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 2,
            value: U256::from(11u64),
            gas_price: U256::one(),
            gas_limit: 100_000,
            data: unknown_input,
            rlp: vec![0xc1, 0x33],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0x34,
            sender,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 3,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: intrinsic_oog_limit,
            data: valid_validator_input.clone(),
            rlp: vec![0xc1, 0x34],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0x35,
            sender,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 3,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: action_oog_limit,
            data: valid_validator_input.clone(),
            rlp: vec![0xc1, 0x35],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0x36,
            sender,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 4,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: 100_000,
            data: valid_validator_input.clone(),
            rlp: vec![0xc1, 0x36],
        }),
    ];
    let pre_execution = pre_chain
        .execute_native_transactions(1.into(), &pre_transactions)
        .unwrap();
    assert_eq!(
        pre_execution
            .receipts
            .iter()
            .map(|receipt| receipt.status_code)
            .collect::<Vec<_>>(),
        vec![1, 0, 0, 0, 0, 1]
    );
    assert_eq!(
        pre_execution.receipts[0].gas_used.as_u64(),
        intrinsic_gas(&valid_total_input, false).unwrap() + DPOS_DEFAULT_METHOD_GAS
    );
    assert_eq!(
        pre_execution.receipts[1].gas_used.as_u64(),
        intrinsic_gas(&DPOS_IS_VALIDATOR_ELIGIBLE_SELECTOR, false).unwrap()
            + DPOS_DEFAULT_METHOD_GAS
    );
    assert_eq!(
        pre_execution.receipts[3].gas_used.as_u64(),
        intrinsic_oog_limit
    );
    assert_eq!(
        pre_execution.receipts[4].gas_used.as_u64(),
        action_oog_limit
    );
    assert!(
        pre_execution
            .receipts
            .iter()
            .all(|receipt| receipt.logs.is_empty())
    );
    assert_eq!(pre_execution.accounts.get(&sender).unwrap().nonce, 5);
    assert_eq!(
        (*pre_execution
            .accounts
            .get(&DPOS_CONTRACT_ADDRESS)
            .unwrap()
            .balance
            .as_u256()),
        initial_dpos_balance + U256::from(7u64)
    );
    assert_eq!(
        pre_execution
            .accounts
            .get(&DPOS_CONTRACT_ADDRESS)
            .unwrap()
            .nonce,
        1
    );

    let cornus_path = temp_db_path("native-eligibility-read-cornus");
    let cornus_storage = Arc::new(Storage::new(Config::new(cornus_path.clone())).unwrap());
    let cornus_chain = FinalChain::new_with_rewards_config(
        cornus_storage.clone(),
        1_000_000.into(),
        0,
        vec![genesis_account(sender, initial_balance)],
        vec![genesis_validator(validator, initial_dpos_balance)],
        dpos_config,
        FinalChainRewardsConfig {
            cornus_period: 1.into(),
            ..Default::default()
        },
    )
    .unwrap();
    let cornus_intrinsic = intrinsic_gas(&valid_validator_input, false).unwrap();
    let cornus_transactions = vec![
        test_transaction(TestTransactionInput {
            hash_byte: 0x41,
            sender,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 0,
            value: U256::from(13u64),
            gas_price: U256::one(),
            gas_limit: 100_000,
            data: valid_validator_input.clone(),
            rlp: vec![0xc1, 0x41],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0x42,
            sender,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 1,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: cornus_intrinsic - 1,
            data: valid_validator_input.clone(),
            rlp: vec![0xc1, 0x42],
        }),
        test_transaction(TestTransactionInput {
            hash_byte: 0x43,
            sender,
            receiver: Some(DPOS_CONTRACT_ADDRESS),
            nonce: 2,
            value: U256::zero(),
            gas_price: U256::one(),
            gas_limit: 100_000,
            data: valid_validator_input,
            rlp: vec![0xc1, 0x43],
        }),
    ];
    let cornus_execution = cornus_chain
        .execute_native_transactions(1.into(), &cornus_transactions)
        .unwrap();
    assert_eq!(
        cornus_execution
            .receipts
            .iter()
            .map(|receipt| (receipt.status_code, receipt.gas_used.as_u64()))
            .collect::<Vec<_>>(),
        vec![
            (0, cornus_intrinsic),
            (0, cornus_intrinsic - 1),
            (1, cornus_intrinsic + DPOS_DEFAULT_METHOD_GAS),
        ]
    );
    assert_eq!(cornus_execution.accounts.get(&sender).unwrap().nonce, 3);
    assert_eq!(
        (*cornus_execution
            .accounts
            .get(&DPOS_CONTRACT_ADDRESS)
            .unwrap()
            .balance
            .as_u256()),
        initial_dpos_balance
    );
    assert_eq!(
        cornus_execution
            .accounts
            .get(&DPOS_CONTRACT_ADDRESS)
            .unwrap()
            .nonce,
        1
    );

    drop(pre_chain);
    drop(pre_storage);
    drop(cornus_chain);
    drop(cornus_storage);
    let _ = std::fs::remove_dir_all(pre_path);
    let _ = std::fs::remove_dir_all(cornus_path);
}

#[test]
fn dpos_authorization_facts_reflect_genesis_and_eligibility_state() {
    let path = temp_db_path("dpos-authorization-facts");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let eligible = [0x61; 20];
    let ineligible = [0x62; 20];
    let final_chain = new_final_chain_with_dpos(
        storage.clone(),
        vec![
            genesis_validator(eligible, U256::from(10_000u64)),
            genesis_validator(ineligible, U256::from(999u64)),
        ],
        U256::from(1_000u64),
        U256::from(1_000u64),
        U256::from(30_000u64),
    );

    let facts = final_chain
        .dag_dpos_authorization_facts(0.into(), eligible)
        .expect("authorization facts should be available for genesis");
    assert!(facts.vrf_key_found);
    assert_eq!(facts.vrf_key, Some([0x61; 32]));
    assert_eq!(facts.sender_eligible_vote_count, 10);
    assert_eq!(facts.vdf_sortition_max_vote_count, 30);
    assert_eq!(facts.eligibility_status, DAG_VERIFY_DPOS_STATUS_ELIGIBLE);

    let facts = final_chain
        .dag_dpos_authorization_facts(0.into(), ineligible)
        .expect("authorization facts should be available for genesis");
    assert!(facts.vrf_key_found);
    assert_eq!(facts.sender_eligible_vote_count, 0);
    assert_eq!(facts.vdf_sortition_max_vote_count, 30);
    assert_eq!(
        facts.eligibility_status,
        DAG_VERIFY_DPOS_STATUS_NOT_ELIGIBLE
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn dpos_authorization_facts_use_total_votes_before_configured_boundary() {
    let path = temp_db_path("dpos-authorization-facts-boundary");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let validator = [0x64; 20];
    let final_chain = new_final_chain_with_dpos_boundary(
        storage.clone(),
        vec![
            genesis_validator(validator, U256::from(10_000u64)),
            genesis_validator([0x65; 20], U256::from(5_000u64)),
        ],
        U256::from(1_000u64),
        U256::from(1_000u64),
        U256::from(30_000u64),
        1,
    );

    let facts = final_chain
        .dag_dpos_authorization_facts(0.into(), validator)
        .expect("authorization facts should be available before boundary");
    assert!(facts.vrf_key_found);
    assert_eq!(facts.sender_eligible_vote_count, 10);
    assert_eq!(facts.vdf_sortition_max_vote_count, 15);
    assert_eq!(facts.eligibility_status, DAG_VERIFY_DPOS_STATUS_ELIGIBLE);

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn dpos_authorization_facts_maps_missing_snapshot_to_unavailable_status() {
    let path = temp_db_path("dpos-authorization-facts-missing-snapshot");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let validator = [0x63; 20];
    let final_chain = new_final_chain_with_dpos(
        storage.clone(),
        vec![genesis_validator(validator, U256::from(10_000u64))],
        U256::from(1_000u64),
        U256::from(1_000u64),
        U256::from(30_000u64),
    );

    let facts = final_chain
        .dag_dpos_authorization_facts(1.into(), validator)
        .expect("authorization facts should return unavailable status instead of error");
    assert!(facts.vrf_key_found);
    assert_eq!(facts.sender_eligible_vote_count, 0);
    assert_eq!(facts.vdf_sortition_max_vote_count, 0);
    assert_eq!(
        facts.eligibility_status, DAG_VERIFY_DPOS_STATUS_SNAPSHOT_UNAVAILABLE,
        "missing snapshot must be carried as data"
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}
