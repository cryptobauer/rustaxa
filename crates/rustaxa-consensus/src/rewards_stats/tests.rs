use super::*;
use rlp::{Rlp, RlpStream};
use rustaxa_storage::{Config, Storage};
use std::time::{SystemTime, UNIX_EPOCH};

fn addr(byte: u8) -> H160 {
    H160::from([byte; 20])
}

fn hash(id: u64) -> H256 {
    H256::from_low_u64_be(id)
}

fn tx(id: u64, gas_price: u64, gas_used: u64) -> RewardTransactionFact {
    RewardTransactionFact {
        hash: hash(id),
        gas_price: U256::from(gas_price),
        gas_used: gas_used.into(),
    }
}

fn dag(author: u8, difficulty: u16, txs: &[u64]) -> RewardDagBlockFact {
    RewardDagBlockFact {
        author: addr(author),
        difficulty,
        transaction_hashes: txs.iter().map(|id| hash(*id)).collect(),
    }
}

fn vote(voter: u8, weight: u64) -> RewardCertVoteFact {
    RewardCertVoteFact {
        voter: addr(voter),
        weight,
        period: 9,
    }
}

fn runtime(frequency: u32) -> RewardsStatsRuntime {
    RewardsStatsRuntime::new(
        RewardsStatsConfig {
            committee_size: 100,
            magnolia_period: 5,
            aspen_part_one_period: 20,
        },
        if frequency == 1 {
            Vec::new()
        } else {
            vec![RewardsFrequencyRule {
                from_period: 0,
                frequency,
            }]
        },
        Vec::new(),
    )
    .unwrap()
}

fn temp_storage(name: &str) -> Storage {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "rustaxa_rewards_stats_{name}_{}_{}",
        std::process::id(),
        nonce
    ));
    Storage::new(Config::new(dir)).unwrap()
}

fn fact(period: u64) -> FinalizedRewardsPeriodFact {
    FinalizedRewardsPeriodFact {
        period,
        block_author: addr(1),
        blocks_per_year: 1234,
        dpos_eligible_total_vote_count: 90,
        transactions: vec![tx(1, 2, 10), tx(2, 3, 20)],
        dag_blocks: vec![dag(2, 7, &[1]), dag(3, 8, &[1, 2])],
        cert_votes: vec![vote(4, 15), vote(5, 25)],
    }
}

fn validator_stats_count(stats_rlp: &[u8]) -> usize {
    Rlp::new(stats_rlp).at(2).unwrap().item_count().unwrap()
}

#[test]
fn historical_distribution_order_preserves_rows_and_rejects_missing_or_duplicate_periods() {
    let mut original = runtime(3);
    original.process_period(fact(1));
    original.process_period(fact(2));
    let before = original.cached_stats_rlp();
    for invalid in [vec![], vec![1, 2], vec![1, 2, 2], vec![1, 2, 4]] {
        assert!(
            original
                .process_period_with_distribution_order(fact(3), &invalid)
                .is_err()
        );
        assert_eq!(original.cached_stats_rlp(), before);
    }
    let mut ascending = original.clone();
    let expected = ascending.process_period(fact(3)).distribution_stats;
    let ordered = original
        .process_period_with_distribution_order(fact(3), &[3, 1, 2])
        .unwrap();
    assert_eq!(
        ordered.distribution_stats,
        vec![
            expected[2].clone(),
            expected[0].clone(),
            expected[1].clone()
        ]
    );
    let mut post = runtime(3);
    post.process_period(fact(22));
    post.process_period(fact(23));
    let before = post.cached_stats_rlp();
    assert!(
        post.process_period_with_distribution_order(fact(24), &[24, 22, 23])
            .is_err()
    );
    assert_eq!(post.cached_stats_rlp(), before);
    let plan = post
        .process_period_with_distribution_order(fact(24), &[22, 23, 24])
        .unwrap();
    assert_eq!(
        plan.distribution_stats
            .iter()
            .map(|row| row.period)
            .collect::<Vec<_>>(),
        vec![22, 23, 24]
    );
}

#[test]
fn default_frequency_distributes_every_period() {
    let mut runtime = runtime(1);
    let plan = runtime.process_period(fact(7));

    assert_eq!(plan.status, RewardsStatsStatus::Applied);
    assert!(!plan.cache_current_period);
    assert!(!plan.clear_cached_stats);
    assert_eq!(plan.distribution_stats.len(), 1);
    assert_eq!(plan.distribution_stats[0].period, 7);
    assert_eq!(validator_stats_count(&plan.current_block_stats_rlp), 4);
}

#[test]
fn interval_caches_then_distributes_ordered_stats() {
    let mut runtime = runtime(3);

    let first = runtime.process_period(fact(1));
    assert!(first.cache_current_period);
    assert!(first.distribution_stats.is_empty());

    let second = runtime.process_period(fact(2));
    assert!(second.cache_current_period);
    assert!(second.distribution_stats.is_empty());

    let third = runtime.process_period(fact(3));
    assert!(!third.cache_current_period);
    assert!(third.clear_cached_stats);
    assert_eq!(
        third
            .distribution_stats
            .iter()
            .map(|entry| entry.period)
            .collect::<Vec<_>>(),
        vec![1, 2, 3]
    );

    runtime.clear_committed(3);
    let next = runtime.process_period(fact(6));
    assert_eq!(next.distribution_stats.len(), 1);
    assert_eq!(next.distribution_stats[0].period, 6);
}

#[test]
fn decodes_structured_distribution_stats() {
    let mut runtime = runtime(2);

    assert!(
        runtime
            .process_period(fact(5))
            .distribution_stats
            .is_empty()
    );
    let plan = runtime.process_period(fact(6));
    let decoded = decode_rewards_block_distributions(&plan.distribution_stats).unwrap();

    assert_eq!(
        decoded.iter().map(|stats| stats.period).collect::<Vec<_>>(),
        vec![5, 6]
    );
    assert_eq!(decoded[0].block_author, addr(1));
    assert_eq!(decoded[0].blocks_per_year, 1234);
    assert_eq!(decoded[0].total_dag_blocks_count, 2);
    assert_eq!(decoded[0].total_votes_weight, 40);
    assert_eq!(decoded[0].max_votes_weight, 90);
    assert_eq!(
        decoded[0].validators_stats.get(&addr(2).0).unwrap(),
        &RewardsValidatorDistribution {
            dag_blocks_count: 1,
            vote_weight: 0,
            fees_rewards: DposTokenAmount::from(U256::from(20u64)),
        }
    );
}

#[test]
fn decode_rewards_block_distributions_rejects_malformed_validator_entry_shape() {
    let mut validators = RlpStream::new_list(1);
    let mut entry = RlpStream::new_list(1);
    entry.append(&addr(4));
    validators.append_raw(&entry.out(), 1);

    let mut block_stats = RlpStream::new_list(6);
    block_stats.append(&addr(1));
    block_stats.append(&1234u32);
    block_stats.append_raw(&validators.out(), 1);
    block_stats.append(&0u32);
    block_stats.append(&0u64);
    block_stats.append(&0u64);

    let err = decode_rewards_block_distributions(&[RewardsStatsPeriodRlp {
        period: 5,
        data: block_stats.out().to_vec(),
    }])
    .unwrap_err();

    assert_eq!(err.to_string(), "REWARDS_STATS_VALIDATOR_ENTRY_ITEM_COUNT");
}

#[test]
fn decode_rewards_block_distributions_rejects_duplicate_validator_records() {
    let mut validators = RlpStream::new_list(2);
    let mut validator_stats = RlpStream::new_list(3);
    validator_stats.append(&1u32);
    validator_stats.append(&0u64);
    validator_stats.append(&U256::from(10u64));

    let mut entry = RlpStream::new_list(2);
    entry.append(&addr(2));
    entry.append_raw(&validator_stats.out(), 1);

    let entry = entry.out().to_vec();
    validators.append_raw(&entry, 1);
    validators.append_raw(&entry, 1);

    let mut block_stats = RlpStream::new_list(6);
    block_stats.append(&addr(1));
    block_stats.append(&1234u32);
    block_stats.append_raw(&validators.out(), 1);
    block_stats.append(&0u32);
    block_stats.append(&0u64);
    block_stats.append(&0u64);

    let err = decode_rewards_block_distributions(&[RewardsStatsPeriodRlp {
        period: 5,
        data: block_stats.out().to_vec(),
    }])
    .unwrap_err();

    assert_eq!(err.to_string(), "REWARDS_STATS_DUPLICATE_VALIDATOR_RLP");
}

#[test]
fn process_period_rejects_fee_calculation_overflow_and_does_not_publish() {
    let mut runtime = runtime(1);
    let mut bad_fact = fact(10);
    bad_fact.transactions = vec![RewardTransactionFact {
        hash: H256::from_low_u64_be(0xF001),
        gas_price: (U256::MAX >> 1) + U256::one(),
        gas_used: 2.into(),
    }];
    bad_fact.dag_blocks.clear();

    let plan = runtime.process_period(bad_fact);
    assert_eq!(plan.status, RewardsStatsStatus::Rejected);
    assert_eq!(plan.error_code, "REWARDS_STATS_FEE_OVERFLOW");
    assert!(runtime.cached_stats_rlp().is_empty());
}

#[test]
fn process_period_rejects_validator_fee_pool_overflow_and_does_not_publish() {
    let mut runtime = runtime(1);
    let overflow_fee = (U256::MAX >> 1) + U256::one();
    let tx_hash_1 = H256::from_low_u64_be(0xF002);
    let tx_hash_2 = H256::from_low_u64_be(0xF003);

    let mut bad_fact = fact(10);
    bad_fact.transactions = vec![
        RewardTransactionFact {
            hash: tx_hash_1,
            gas_price: overflow_fee,
            gas_used: 1.into(),
        },
        RewardTransactionFact {
            hash: tx_hash_2,
            gas_price: overflow_fee,
            gas_used: 1.into(),
        },
    ];
    bad_fact.dag_blocks = vec![RewardDagBlockFact {
        author: addr(2),
        difficulty: 7,
        transaction_hashes: vec![tx_hash_1, tx_hash_2],
    }];

    let plan = runtime.process_period(bad_fact);
    assert_eq!(plan.status, RewardsStatsStatus::Rejected);
    assert_eq!(plan.error_code, "REWARDS_STATS_VALIDATOR_FEE_OVERFLOW");
    assert!(runtime.cached_stats_rlp().is_empty());
}

#[test]
fn pre_magnolia_ignores_transaction_fees() {
    let mut runtime = runtime(1);
    let plan = runtime.process_period(fact(4));
    let validators = Rlp::new(&plan.current_block_stats_rlp).at(2).unwrap();

    for entry in validators.iter() {
        let value = entry.at(1).unwrap();
        let fee = value.val_at::<U256>(2).unwrap();
        assert_eq!(fee, U256::zero());
    }
}

#[test]
fn aspen_counts_minimum_difficulty_blocks_and_preserves_fees() {
    let mut runtime = runtime(1);
    let mut aspen_fact = fact(20);
    aspen_fact.dag_blocks = vec![
        dag(2, 8, &[1]),
        dag(3, 7, &[2]),
        dag(4, 7, &[1]),
        dag(5, 9, &[99]),
    ];
    let plan = runtime.process_period(aspen_fact);
    let rlp = Rlp::new(&plan.current_block_stats_rlp);

    assert_eq!(rlp.val_at::<u32>(3).unwrap(), 2);
    let validators = rlp.at(2).unwrap();
    let mut dag_counts = BTreeMap::new();
    let mut fees = BTreeMap::new();
    for entry in validators.iter() {
        let validator = entry.val_at::<H160>(0).unwrap();
        let value = entry.at(1).unwrap();
        dag_counts.insert(validator, value.val_at::<u32>(0).unwrap());
        fees.insert(validator, value.val_at::<U256>(2).unwrap());
    }
    assert_eq!(dag_counts.get(&addr(3)), Some(&1));
    assert_eq!(dag_counts.get(&addr(4)), Some(&1));
    assert_eq!(fees.get(&addr(2)), Some(&U256::from(20)));
    assert_eq!(fees.get(&addr(3)), Some(&U256::from(60)));
}

#[test]
fn duplicate_cert_voter_is_rejected() {
    let mut runtime = runtime(1);
    let mut bad = fact(7);
    bad.cert_votes = vec![vote(4, 10), vote(4, 20)];

    let plan = runtime.process_period(bad);
    assert_eq!(plan.status, RewardsStatsStatus::Rejected);
    assert_eq!(plan.error_code, "REWARDS_STATS_DUPLICATE_VOTER");
}

#[test]
fn cached_stats_snapshot_returns_ordered_rlp_rows() {
    let mut runtime = runtime(3);

    let second = runtime.process_period(fact(2));
    let first = runtime.process_period(fact(1));

    assert!(second.cache_current_period);
    assert!(first.cache_current_period);
    assert_eq!(
        runtime
            .cached_stats_rlp()
            .into_iter()
            .map(|entry| entry.period)
            .collect::<Vec<_>>(),
        vec![1, 2]
    );
}

#[test]
fn runtime_from_storage_clears_stale_rows_at_restart_boundary() {
    let storage = temp_storage("restart_clear");
    let mut runtime = runtime(3);
    let plan = runtime.process_period(fact(1));
    assert!(plan.cache_current_period);
    storage
        .metadata()
        .write_block_rewards_stats(plan.current_period, &plan.current_block_stats_rlp)
        .unwrap();
    assert_eq!(
        storage.metadata().block_rewards_stats_rlp().unwrap().len(),
        1
    );

    let restored = rewards_stats_runtime_from_storage(
        &storage,
        RewardsStatsConfig {
            committee_size: 100,
            magnolia_period: 5,
            aspen_part_one_period: 20,
        },
        vec![RewardsFrequencyRule {
            from_period: 0,
            frequency: 3,
        }],
        3,
    )
    .unwrap();

    assert!(restored.cached_stats_rlp().is_empty());
    assert!(
        storage
            .metadata()
            .block_rewards_stats_rlp()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn restore_uses_latest_applicable_rule_and_preserves_rows_on_invalid_schedule() {
    let storage = temp_storage("restore_schedule");
    let row = runtime(5).process_period(fact(2)).current_block_stats_rlp;
    storage
        .metadata()
        .write_block_rewards_stats(2, &row)
        .unwrap();
    let rules = vec![
        RewardsFrequencyRule {
            from_period: 2,
            frequency: 5,
        },
        RewardsFrequencyRule {
            from_period: 0,
            frequency: 3,
        },
    ];
    let restored =
        rewards_stats_runtime_from_storage(&storage, runtime(5).config, rules.clone(), 3).unwrap();
    assert_eq!(
        restored.cached_stats_rlp(),
        vec![RewardsStatsPeriodRlp {
            period: 2,
            data: row.clone()
        }]
    );

    let mut invalid = rules;
    invalid.sort_by_key(|rule| rule.from_period);
    invalid.push(RewardsFrequencyRule {
        from_period: 10,
        frequency: 0,
    });
    assert_eq!(
        rewards_stats_runtime_from_storage(&storage, runtime(5).config, invalid, 5)
            .unwrap_err()
            .to_string(),
        "REWARDS_STATS_ZERO_FREQUENCY"
    );
    assert_eq!(
        storage.metadata().block_rewards_stats_rlp().unwrap(),
        vec![(2, row)]
    );
}
