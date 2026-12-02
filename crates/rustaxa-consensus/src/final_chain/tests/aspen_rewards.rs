use super::*;

#[test]
fn finalize_block_distributes_aspen_part_two_dynamic_rewards_and_supply() {
    let path = temp_db_path("finalize-aspen-part-two-dynamic-rewards");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let validator = [0x65; 20];
    let receiver = [0x66; 20];
    let signing_key = SigningKey::from_slice(&[19u8; 32]).unwrap();
    let period = 1u64;
    let pbft_block = signed_pbft_block(&signing_key, period, 191);
    let transaction_rlp = vec![0xc1, 0xB1];
    let transaction = test_transaction(TestTransactionInput {
        hash_byte: 0xB1,
        sender: validator,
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
    let genesis_validator = genesis_validator_with_metadata(
        validator,
        U256::from(10_000u64),
        [0x67; 20],
        2_500,
        "validator",
        "endpoint",
    );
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
        aspen_part_one_period: 0.into(),
        aspen_part_two_period: 1.into(),
        max_block_author_reward_percent: 0,
        dag_proposers_reward_percent: 100,
        yield_percentage: 1,
        dpos_blocks_per_year: 10,
        genesis_balance_sum: Some(DposTokenAmount::from(U256::from(1_000_000u64))),
        aspen_max_supply: DposTokenAmount::from(U256::from(2_000_000u64)),
        rewards_distribution_frequency: vec![(0.into(), 1)],
        ..Default::default()
    };
    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        100_000.into(),
        0,
        vec![genesis_account(validator, U256::from(1_000_000u64))],
        vec![genesis_validator.clone()],
        genesis_dpos_config.clone(),
        rewards_config.clone(),
    )
    .unwrap();

    let (header_rlp, _) = final_chain
        .finalize_block(
            pbft_block,
            vec![transaction.clone()],
            vec![FinalizationDagBlock {
                author: validator,
                difficulty: 0,
                transaction_hashes: vec![transaction.hash],
            }],
        )
        .unwrap();

    assert_eq!(
        Rlp::new(&header_rlp).val_at::<U256>(11).unwrap(),
        U256::from(1_000u64)
    );
    assert_eq!(
        balance_of(&final_chain, DPOS_CONTRACT_ADDRESS),
        U256::from(11_000u64)
    );
    assert_eq!(
        final_chain
            .dpos_total_amount_delegated(period.into())
            .unwrap(),
        u256_to_big_endian(U256::from(10_000u64))
    );
    assert_eq!(final_chain.dpos_yield(period.into()).unwrap(), 1_000_000u64);
    assert_eq!(
        final_chain.dpos_total_supply(period.into()).unwrap(),
        u256_to_big_endian(U256::from(1_001_000u64))
    );
    let validator_info = final_chain
        .call(dpos_call_request(period, get_validator_input(validator)))
        .unwrap();
    assert_eq!(
        u256_from_big_endian(&validator_info.code_retval[64..96]),
        U256::from(250u64)
    );
    let snapshot = final_chain
        .dpos_snapshot_at_finalized_block(period.into())
        .unwrap();
    match snapshot.aspen_supply_state {
        AspenSupplyState::Migrated {
            total_supply,
            current_yield,
        } => {
            assert_eq!(total_supply.as_u256(), U256::from(1_001_000u64));
            assert_eq!(current_yield, AspenYield(1_000_000));
        }
        _ => panic!("expected migrated Aspen supply state"),
    }
    assert_eq!(
        snapshot
            .delegator_rewards
            .get(&validator)
            .map(|reward| reward.as_u256())
            .unwrap(),
        U256::from(750u64)
    );
    assert_single_delegation(
        &final_chain,
        period,
        validator,
        validator,
        U256::from(10_000u64),
        U256::from(750u64),
    );

    drop(final_chain);
    let restarted = FinalChain::new_with_rewards_config(
        storage.clone(),
        100_000.into(),
        0,
        vec![genesis_account(validator, U256::from(1_000_000u64))],
        vec![genesis_validator],
        genesis_dpos_config,
        rewards_config,
    )
    .unwrap();
    assert_eq!(restarted.dpos_yield(period.into()).unwrap(), 1_000_000);
    assert_eq!(
        restarted.dpos_total_supply(period.into()).unwrap(),
        u256_to_big_endian(U256::from(1_001_000u64))
    );
    let restarted_snapshot = restarted
        .dpos_snapshot_at_finalized_block(period.into())
        .unwrap();
    assert!(matches!(
        restarted_snapshot.aspen_supply_state,
        AspenSupplyState::Migrated { .. }
    ));
    assert_eq!(
        restarted_snapshot
            .delegator_rewards
            .get(&validator)
            .map(StoredDposTokenAmount::as_u256),
        Some(U256::from(750u64))
    );
    drop(restarted);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn genesis_hardfork_boundaries_activate_aspen_and_cacti() {
    let path = temp_db_path("genesis-aspen-cacti-activation");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let mut final_chain = new_final_chain_with_dpos(
        storage,
        vec![genesis_validator([0x69; 20], U256::from(10_000u64))],
        U256::zero(),
        U256::from(1_000u64),
        U256::from(30_000u64),
    );
    final_chain.rewards_config.aspen_part_two_period = 0.into();
    final_chain.rewards_config.cacti_period = 0.into();
    final_chain.rewards_config.dpos_blocks_per_year = 11;
    let stats = RewardsBlockDistribution {
        period: 0,
        block_author: H160::zero(),
        blocks_per_year: 7,
        validators_stats: BTreeMap::new(),
        total_dag_blocks_count: 0,
        total_votes_weight: 0,
        max_votes_weight: 0,
    };

    assert!(final_chain.aspen_part_two_active(0.into()));
    assert_eq!(
        final_chain
            .reward_blocks_per_year(0.into(), &stats)
            .unwrap(),
        7
    );

    drop(final_chain);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn zero_configured_yield_disables_aspen_dynamic_rewards() {
    let path = temp_db_path("zero-yield-disables-aspen-rewards");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let validator = [0x6a; 20];
    let mut final_chain = new_final_chain_with_dpos(
        storage,
        vec![genesis_validator(validator, U256::from(10_000u64))],
        U256::zero(),
        U256::from(1_000u64),
        U256::from(30_000u64),
    );
    final_chain.rewards_config.aspen_part_two_period = 0.into();
    final_chain.rewards_config.genesis_balance_sum =
        Some(DposTokenAmount::from(U256::from(10_000u64)));
    final_chain.rewards_config.aspen_max_supply = DposTokenAmount::from(U256::from(20_000u64));
    final_chain.rewards_config.yield_percentage = 0;
    let snapshot = final_chain
        .dpos_snapshot_at_finalized_block(FinalChainBlockNumber::GENESIS)
        .unwrap();
    let stats = RewardsBlockDistribution {
        period: 1,
        block_author: H160(validator),
        blocks_per_year: 10,
        validators_stats: BTreeMap::from([(
            validator,
            crate::RewardsValidatorDistribution {
                vote_weight: 1,
                ..Default::default()
            },
        )]),
        total_dag_blocks_count: 0,
        total_votes_weight: 1,
        max_votes_weight: 1,
    };

    let plan = final_chain
        .plan_minted_rewards(1.into(), &[stats], &snapshot)
        .unwrap();
    assert_eq!(plan.total_minted_reward, DposTokenAmount::zero());
    assert_eq!(plan.supply_after, snapshot.aspen_supply_state);

    drop(final_chain);
    let _ = std::fs::remove_dir_all(path);
}
