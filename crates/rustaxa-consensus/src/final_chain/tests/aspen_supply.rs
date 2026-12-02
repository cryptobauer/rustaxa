use super::*;

#[test]
fn aspen_supply_state_codec_preserves_valid_provenance_and_rejects_conflicts() {
    let fixed_one = [vec![0; 31], vec![1]].concat();
    let unmigrated = decode_aspen_supply_state(fixed_one.clone(), Vec::new(), 0).unwrap();
    assert_eq!(
        unmigrated.minted_tokens().unwrap().to_snapshot_bytes(),
        fixed_one
    );

    let migrated = decode_aspen_supply_state(Vec::new(), vec![2], 17).unwrap();
    match migrated {
        AspenSupplyState::Migrated {
            total_supply,
            current_yield,
        } => {
            assert_eq!(total_supply.to_snapshot_bytes(), vec![2]);
            assert_eq!(current_yield, AspenYield(17));
        }
        AspenSupplyState::Unmigrated { .. } => panic!("expected migrated supply state"),
    }

    for (minted, supply, current_yield, expected) in [
        (
            vec![1],
            vec![2],
            0,
            "FINAL_CHAIN_DPOS_ASPEN_SUPPLY_STATE_CONFLICT",
        ),
        (
            Vec::new(),
            Vec::new(),
            1,
            "FINAL_CHAIN_DPOS_ASPEN_YIELD_WITHOUT_SUPPLY",
        ),
        (
            vec![1],
            Vec::new(),
            1,
            "FINAL_CHAIN_DPOS_ASPEN_YIELD_WITHOUT_SUPPLY",
        ),
        (
            Vec::new(),
            vec![0; 32],
            0,
            "FINAL_CHAIN_DPOS_ASPEN_ZERO_TOTAL_SUPPLY",
        ),
        (
            vec![0, 1],
            Vec::new(),
            0,
            "FINAL_CHAIN_DPOS_STORED_AMOUNT_SHORT_LEADING_ZERO",
        ),
        (
            Vec::new(),
            vec![1; 33],
            0,
            "FINAL_CHAIN_DPOS_STORED_AMOUNT_EXCEEDS_U256",
        ),
    ] {
        let error = decode_aspen_supply_state(minted, supply, current_yield).unwrap_err();
        assert!(error.to_string().contains(expected), "{error:#}");
    }
}

#[test]
fn aspen_supply_history_rejects_phase_and_amount_regressions() {
    let unmigrated = |amount| AspenSupplyState::Unmigrated {
        minted_tokens: stored_amount(U256::from(amount)),
    };
    let migrated = |amount| AspenSupplyState::Migrated {
        total_supply: stored_amount(U256::from(amount)),
        current_yield: AspenYield(7),
    };

    validate_aspen_supply_history(&unmigrated(1), &unmigrated(2)).unwrap();
    validate_aspen_supply_history(&unmigrated(2), &migrated(10)).unwrap();
    validate_aspen_supply_history(&migrated(10), &migrated(11)).unwrap();

    for (previous, current, expected) in [
        (
            unmigrated(2),
            unmigrated(1),
            "FINAL_CHAIN_DPOS_ASPEN_MINTED_TOKENS_REGRESSION",
        ),
        (
            migrated(10),
            unmigrated(2),
            "FINAL_CHAIN_DPOS_ASPEN_MIGRATION_PHASE_REGRESSION",
        ),
        (
            migrated(11),
            migrated(10),
            "FINAL_CHAIN_DPOS_ASPEN_TOTAL_SUPPLY_REGRESSION",
        ),
    ] {
        assert_eq!(
            validate_aspen_supply_history(&previous, &current)
                .unwrap_err()
                .to_string(),
            expected
        );
    }
}

#[test]
fn aspen_enabled_config_rejects_invalid_activation_order_and_initial_supply() {
    let path = temp_db_path("invalid-aspen-config");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let new_chain = |rewards_config| {
        FinalChain::new_with_rewards_config(
            storage.clone(),
            0.into(),
            0,
            vec![],
            vec![],
            GenesisDposConfig::default(),
            rewards_config,
        )
    };

    let invalid_order = match new_chain(FinalChainRewardsConfig {
        aspen_part_one_period: 2.into(),
        aspen_part_two_period: 1.into(),
        ..Default::default()
    }) {
        Ok(_) => panic!("invalid Aspen activation order should reject construction"),
        Err(error) => error,
    };
    assert_eq!(
        invalid_order.to_string(),
        "FINAL_CHAIN_DPOS_ASPEN_PART_TWO_BEFORE_PART_ONE"
    );

    let excessive_supply = match new_chain(FinalChainRewardsConfig {
        aspen_part_two_period: 1.into(),
        genesis_balance_sum: Some(DposTokenAmount::from(U256::from(8))),
        aspen_generated_rewards: DposTokenAmount::from(U256::from(3)),
        aspen_max_supply: DposTokenAmount::from(U256::from(10)),
        ..Default::default()
    }) {
        Ok(_) => panic!("excessive Aspen initial supply should reject construction"),
        Err(error) => error,
    };
    assert_eq!(
        excessive_supply.to_string(),
        "FINAL_CHAIN_DPOS_ASPEN_CONFIGURED_SUPPLY_EXCEEDS_MAXIMUM"
    );
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalize_block_distributes_fixed_yield_minted_dag_rewards() {
    let path = temp_db_path("finalize-fixed-yield-minted-rewards");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let period = 1u64;
    let sender = [0x61; 20];
    let receiver = [0x62; 20];
    let dag_author = [0x63; 20];
    let genesis_validator = genesis_validator_with_metadata(
        dag_author,
        U256::from(10_000u64),
        [0x64; 20],
        2_500,
        "validator",
        "endpoint",
    );
    let signing_key = SigningKey::from_slice(&[18u8; 32]).unwrap();
    let pbft_block = signed_pbft_block(&signing_key, period, 181);
    let transaction_rlp = vec![0xc1, 0xA1];
    let transaction = test_transaction(TestTransactionInput {
        hash_byte: 0xA1,
        sender,
        receiver: Some(receiver),
        nonce: 0,
        value: U256::from(1u64),
        gas_price: U256::zero(),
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
    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        100_000.into(),
        0,
        vec![genesis_account(sender, U256::from(1_000_000u64))],
        vec![genesis_validator],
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
            ..Default::default()
        },
    )
    .unwrap();

    let (header_rlp, _) = final_chain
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
        Rlp::new(&header_rlp).val_at::<U256>(11).unwrap(),
        U256::from(200u64)
    );
    assert_eq!(
        balance_of(&final_chain, DPOS_CONTRACT_ADDRESS),
        U256::from(10_200u64)
    );
    let validator_info = final_chain
        .call(dpos_call_request(period, get_validator_input(dag_author)))
        .unwrap();
    assert_eq!(
        u256_from_big_endian(&validator_info.code_retval[64..96]),
        U256::from(50u64)
    );
    let snapshot = final_chain
        .dpos_snapshot_at_finalized_block(period.into())
        .unwrap();
    assert_eq!(
        snapshot
            .delegator_rewards
            .get(&dag_author)
            .map(|reward| reward.as_u256())
            .unwrap(),
        U256::from(150u64)
    );
    assert_single_delegation(
        &final_chain,
        period,
        dag_author,
        dag_author,
        U256::from(10_000u64),
        U256::from(150u64),
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn aspen_supply_migration_is_lazy_and_does_not_reapply_inputs() {
    let path = temp_db_path("aspen-supply-lazy-migration");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let validator = [0x79; 20];
    let mut final_chain = new_final_chain_with_dpos(
        storage,
        vec![genesis_validator(validator, U256::from(10_000u64))],
        U256::zero(),
        U256::from(1_000u64),
        U256::from(30_000u64),
    );
    final_chain.rewards_config.aspen_part_two_period = 1.into();
    final_chain.rewards_config.genesis_balance_sum =
        Some(DposTokenAmount::from(U256::from(1_000u64)));
    final_chain.rewards_config.aspen_generated_rewards = DposTokenAmount::from(U256::from(100u64));
    final_chain.rewards_config.aspen_max_supply = DposTokenAmount::from(U256::from(2_000u64));
    final_chain.rewards_config.dpos_blocks_per_year = 10;
    final_chain.rewards_config.yield_percentage = 1;

    let mut snapshot = final_chain
        .dpos_snapshot_at_finalized_block(0.into())
        .unwrap();
    snapshot.aspen_supply_state = AspenSupplyState::Unmigrated {
        minted_tokens: stored_amount(U256::from(50u64)),
    };

    let no_distribution = final_chain
        .plan_minted_rewards(1.into(), &[], &snapshot)
        .unwrap();
    assert_eq!(no_distribution.supply_after, snapshot.aspen_supply_state);

    let zero_allocated_stats = RewardsBlockDistribution {
        period: 1,
        block_author: H160::from([0x99; 20]),
        blocks_per_year: 10,
        validators_stats: BTreeMap::new(),
        total_dag_blocks_count: 0,
        total_votes_weight: 0,
        max_votes_weight: 0,
    };
    let first_distribution = final_chain
        .plan_minted_rewards(
            1.into(),
            std::slice::from_ref(&zero_allocated_stats),
            &snapshot,
        )
        .unwrap();
    assert!(first_distribution.total_minted_reward.is_zero());
    let AspenSupplyState::Migrated { total_supply, .. } = &first_distribution.supply_after else {
        panic!("first Aspen distribution must migrate supply");
    };
    assert_eq!(total_supply.as_u256(), U256::from(1_150u64));

    snapshot.aspen_supply_state = first_distribution.supply_after;
    let later_distribution = final_chain
        .plan_minted_rewards(2.into(), &[zero_allocated_stats], &snapshot)
        .unwrap();
    let AspenSupplyState::Migrated { total_supply, .. } = later_distribution.supply_after else {
        panic!("migrated state must remain migrated");
    };
    assert_eq!(total_supply.as_u256(), U256::from(1_150u64));

    drop(final_chain);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn aspen_supply_cap_failure_drops_the_planned_candidate() {
    let path = temp_db_path("aspen-supply-cap-failure");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let validator = [0x7a; 20];
    let mut final_chain = new_final_chain_with_dpos(
        storage,
        vec![genesis_validator(validator, U256::from(10_000u64))],
        U256::zero(),
        U256::from(1_000u64),
        U256::from(30_000u64),
    );
    final_chain.rewards_config.aspen_part_two_period = 1.into();
    final_chain.rewards_config.genesis_balance_sum =
        Some(DposTokenAmount::from(U256::from(1_000u64)));
    final_chain.rewards_config.aspen_generated_rewards = DposTokenAmount::from(U256::from(100u64));
    final_chain.rewards_config.aspen_max_supply = DposTokenAmount::from(U256::from(1_200u64));
    final_chain.rewards_config.dpos_blocks_per_year = 1;
    final_chain.rewards_config.dag_proposers_reward_percent = 100;
    final_chain.rewards_config.yield_percentage = 1;

    let mut snapshot = final_chain
        .dpos_snapshot_at_finalized_block(0.into())
        .unwrap();
    snapshot.aspen_supply_state = AspenSupplyState::Unmigrated {
        minted_tokens: stored_amount(U256::from(50u64)),
    };
    let snapshot_before = snapshot.clone();
    let stats = RewardsBlockDistribution {
        period: 1,
        block_author: H160::from(validator),
        blocks_per_year: 1,
        validators_stats: BTreeMap::from([(
            validator,
            crate::rewards_stats::RewardsValidatorDistribution {
                dag_blocks_count: 1,
                vote_weight: 0,
                fees_rewards: DposTokenAmount::zero(),
            },
        )]),
        total_dag_blocks_count: 1,
        total_votes_weight: 0,
        max_votes_weight: 0,
    };

    let error = final_chain
        .plan_minted_rewards(1.into(), &[stats], &snapshot)
        .unwrap_err();
    assert!(error.to_string().contains("exceeds maximum supply"));
    assert_eq!(snapshot, snapshot_before);

    drop(final_chain);
    let _ = std::fs::remove_dir_all(path);
}
