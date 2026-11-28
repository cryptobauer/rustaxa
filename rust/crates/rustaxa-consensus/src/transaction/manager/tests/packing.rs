use super::*;

fn tx(hash: u8, gas: u64) -> TransactionPackCandidate {
    TransactionPackCandidate {
        hash: H256::from([hash; 32]),
        declared_gas: gas,
    }
}

#[test]
fn max_candidate_count_matches_weight_limit_floor() {
    let planner = TransactionPackingPlanner::new(63_000, 21_000).unwrap();
    assert_eq!(planner.max_candidate_count(), 3);
}

#[test]
fn candidate_fit_uses_accepted_estimate_weight() {
    let mut planner = TransactionPackingPlanner::new(63_000, 21_000).unwrap();

    assert!(
        planner
            .consider_candidate(tx(1, 40_000))
            .unwrap()
            .should_estimate
    );
    let first = planner
        .record_estimate(TransactionPackEstimate {
            hash: H256::from([1; 32]),
            gas_used: 40_000,
        })
        .unwrap();
    assert!(first.selected);
    assert!(!first.stop);

    assert!(
        !planner
            .consider_candidate(tx(2, 24_000))
            .unwrap()
            .should_estimate
    );
    assert!(
        planner
            .consider_candidate(tx(3, 23_000))
            .unwrap()
            .should_estimate
    );
}

#[test]
fn invalid_estimate_requests_non_proposable_demote_without_weight_change() {
    let mut planner = TransactionPackingPlanner::new(63_000, 21_000).unwrap();
    let invalid = planner
        .record_estimate(TransactionPackEstimate {
            hash: H256::from([1; 32]),
            gas_used: 20_999,
        })
        .unwrap();

    assert!(!invalid.selected);
    assert!(invalid.demote_to_non_proposable);
    assert!(!invalid.stop);
    assert!(
        planner
            .consider_candidate(tx(2, 63_000))
            .unwrap()
            .should_estimate
    );
}

#[test]
fn stop_matches_legacy_remaining_minimum_rule() {
    let mut planner = TransactionPackingPlanner::new(63_000, 21_000).unwrap();
    let outcome = planner
        .record_estimate(TransactionPackEstimate {
            hash: H256::from([1; 32]),
            gas_used: 42_000,
        })
        .unwrap();

    assert!(outcome.selected);
    assert!(outcome.stop);
}

#[test]
fn gas_estimation_cache_keys_by_hash_and_period() {
    let mut cache = TransactionGasEstimationCache::new(4, 1);
    let key = TransactionGasEstimationCacheKey {
        hash: H256::from([1; 32]),
        proposal_period: 7,
    };

    assert!(cache.get(key).unwrap().is_none());
    assert!(cache.insert(key, 21_000, vec![9, 8, 7]).unwrap());
    assert_eq!(
        cache.get(key).unwrap(),
        Some(TransactionGasEstimationCacheEntry {
            gas_used: 21_000,
            result_rlp: vec![9, 8, 7],
        })
    );
    assert!(
        cache
            .get(TransactionGasEstimationCacheKey {
                hash: H256::from([1; 32]),
                proposal_period: 8,
            })
            .unwrap()
            .is_none()
    );
}

#[test]
fn gas_estimation_cache_eviction_is_bounded_fifo() {
    let mut cache = TransactionGasEstimationCache::new(2, 1);
    for hash in 1..=3 {
        cache
            .insert(
                TransactionGasEstimationCacheKey {
                    hash: H256::from([hash; 32]),
                    proposal_period: 1,
                },
                hash as u64,
                vec![hash],
            )
            .unwrap();
    }

    assert_eq!(cache.len(), 2);
    assert!(
        cache
            .get(TransactionGasEstimationCacheKey {
                hash: H256::from([1; 32]),
                proposal_period: 1,
            })
            .unwrap()
            .is_none()
    );
    assert_eq!(
        cache
            .get(TransactionGasEstimationCacheKey {
                hash: H256::from([2; 32]),
                proposal_period: 1,
            })
            .unwrap(),
        Some(TransactionGasEstimationCacheEntry {
            gas_used: 2,
            result_rlp: vec![2],
        })
    );
}

#[test]
fn gas_estimation_cache_rejects_zero_hash_and_empty_payload() {
    let mut cache = TransactionGasEstimationCache::new(2, 1);
    let zero_key = TransactionGasEstimationCacheKey {
        hash: H256::zero(),
        proposal_period: 1,
    };

    assert!(cache.get(zero_key).is_err());
    assert!(cache.insert(zero_key, 1, vec![1]).is_err());
    assert!(
        cache
            .insert(
                TransactionGasEstimationCacheKey {
                    hash: H256::from([1; 32]),
                    proposal_period: 1,
                },
                1,
                Vec::new(),
            )
            .is_err()
    );
}
