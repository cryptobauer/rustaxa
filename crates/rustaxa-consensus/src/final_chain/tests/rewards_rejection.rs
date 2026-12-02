use super::*;

#[test]
fn finalize_block_rejects_dpos_fee_reward_account_overflow_without_publishing_block() {
    let path = temp_db_path("finalize-dpos-fee-reward-overflow");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let period = 1u64;
    let sender = [0x28; 20];
    let receiver = [0x29; 20];
    let dag_author = [0x2A; 20];
    let genesis_validator = genesis_validator(dag_author, U256::from(10_000u64));
    let signing_key = SigningKey::from_slice(&[16u8; 32]).unwrap();
    let pbft_block = signed_pbft_block(&signing_key, period, 151);
    let transaction_rlp = vec![0xc1, 0x93];
    let transaction = test_transaction(TestTransactionInput {
        hash_byte: 0x93,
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
    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        100_000.into(),
        0,
        vec![
            genesis_account(sender, U256::from(1_000_000u64)),
            genesis_account(DPOS_CONTRACT_ADDRESS, U256::MAX - U256::from(10_000u64)),
        ],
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
            rewards_distribution_frequency: vec![(0.into(), 1)],
            ..Default::default()
        },
    )
    .unwrap();

    let error = final_chain
        .finalize_block(
            pbft_block,
            vec![transaction.clone()],
            vec![FinalizationDagBlock {
                author: dag_author,
                difficulty: 0,
                transaction_hashes: vec![transaction.hash],
            }],
        )
        .unwrap_err()
        .to_string();

    assert!(error.contains("DPoS contract fee reward balance overflow"));
    assert_eq!(final_chain.last_block_number().unwrap(), 0);
    assert_eq!(balance_of(&final_chain, sender), U256::from(1_000_000u64));
    assert_eq!(balance_of(&final_chain, receiver), U256::zero());
    assert_eq!(balance_of(&final_chain, DPOS_CONTRACT_ADDRESS), U256::MAX);
    assert!(
        storage
            .metadata()
            .block_rewards_stats_rlp()
            .unwrap()
            .is_empty()
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalize_block_rejects_duplicate_rewards_cert_voters_without_publishing_block() {
    let path = temp_db_path("finalize-duplicate-cert-voters");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let validator = [0x27; 20];
    let genesis_validator = genesis_validator(validator, U256::from(10_000u64));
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
    let signing_key = SigningKey::from_slice(&[15u8; 32]).unwrap();
    let period = 1u64;
    let pbft_block = signed_pbft_block(&signing_key, period, 141);
    write_period_data(&storage, period, &pbft_block, &[]);
    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        100_000.into(),
        0,
        vec![],
        vec![genesis_validator],
        genesis_dpos_config,
        FinalChainRewardsConfig {
            committee_size: 100,
            magnolia_period: 0.into(),
            aspen_part_one_period: u64::MAX.into(),
            rewards_distribution_frequency: vec![(0.into(), 2)],
            ..Default::default()
        },
    )
    .unwrap();

    let error = final_chain
        .finalize_block_with_rewards_facts(
            pbft_block,
            vec![],
            vec![],
            0,
            vec![
                RewardCertVoteFact {
                    voter: validator.into(),
                    weight: 10,
                    period,
                },
                RewardCertVoteFact {
                    voter: validator.into(),
                    weight: 11,
                    period,
                },
            ],
        )
        .unwrap_err()
        .to_string();

    assert!(error.contains("REWARDS_STATS_DUPLICATE_VOTER"));
    assert_eq!(final_chain.last_block_number().unwrap(), 0);
    assert!(
        storage
            .metadata()
            .block_rewards_stats_rlp()
            .unwrap()
            .is_empty()
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}
