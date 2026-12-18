use super::*;

fn entry(sender: u8, nonce: u64, gas_price: u64, hash: u8) -> TransactionQueueEntry {
    TransactionQueueEntry {
        hash: H256::from([hash; 32]),
        sender: H160::from([sender; 20]),
        nonce: U256::from(nonce),
        gas_price: U256::from(gas_price),
        gas: 100,
        data_size: 4,
        rlp: vec![hash; 4],
        last_block_number: 1,
    }
}

#[test]
fn orders_by_account_nonce_before_later_higher_price() {
    let mut queue = TransactionQueue::new(100);
    queue.insert(entry(1, 1, 5, 1), true).unwrap();
    queue.insert(entry(1, 2, 6, 2), true).unwrap();
    queue.insert(entry(2, 1, 4, 3), true).unwrap();

    assert_eq!(
        queue.ordered_hashes(3),
        vec![
            H256::from([1; 32]),
            H256::from([2; 32]),
            H256::from([3; 32])
        ]
    );
}

#[test]
fn maximum_inclusion_price_wraps_like_the_legacy_bid() {
    let mut queue = TransactionQueue::new(100);
    let mut candidate = entry(1, 1, 0, 1);
    candidate.gas_price = U256::MAX;
    queue.insert(candidate, true).unwrap();
    assert_eq!(queue.min_gas_price_for_block_inclusion(100), U256::zero());
}

#[test]
fn equal_prices_use_sender_order_after_advancing_a_nonce() {
    let mut queue = TransactionQueue::new(100);
    queue.insert(entry(2, 1, 5, 1), true).unwrap();
    queue.insert(entry(1, 2, 5, 2), true).unwrap();
    queue.insert(entry(1, 1, 5, 3), true).unwrap();

    assert_eq!(
        queue.ordered_hashes(3),
        [
            H256::from([3; 32]),
            H256::from([2; 32]),
            H256::from([1; 32])
        ]
    );
}

#[test]
fn replaces_same_sender_nonce_with_higher_gas_price() {
    let mut queue = TransactionQueue::new(100);
    queue.insert(entry(1, 1, 1, 1), true).unwrap();
    let outcome = queue.insert(entry(1, 1, 10, 2), true).unwrap();

    assert_eq!(queue.size(), 1);
    assert_eq!(outcome.demoted_hashes, vec![H256::from([1; 32])]);
    assert_eq!(queue.ordered_hashes(10), vec![H256::from([2; 32])]);
    assert!(queue.contains(H256::from([1; 32])));
}

#[test]
fn caps_multi_account_queue_at_max_size() {
    let mut queue = TransactionQueue::new(100);

    for hash in 1_u8..=101 {
        let outcome = queue
            .insert(entry(hash, 0, u64::from(hash) + 1, hash), true)
            .unwrap();
        if hash <= 100 {
            assert!(outcome.overflow_removed_hashes.is_empty());
        } else {
            assert_eq!(outcome.overflow_removed_hashes.len(), 1);
        }
    }

    assert_eq!(queue.size(), 100);
}

#[test]
fn erase_plan_reports_removed_entry_metadata() {
    let mut queue = TransactionQueue::new(100);
    queue.insert(entry(1, 1, 1, 1), true).unwrap();

    let outcome = queue.erase_plan(H256::from([1; 32]));
    assert!(outcome.removed);
    assert!(outcome.removed_proposable);
    assert_eq!(outcome.removed_entry.unwrap().hash, H256::from([1; 32]));
    assert!(!queue.contains(H256::from([1; 32])));
}

#[test]
fn demote_returns_explicit_status() {
    let mut queue = TransactionQueue::new(100);
    queue.insert(entry(1, 1, 10, 1), true).unwrap();

    let outcome = queue.demote(H256::from([1; 32]), 33);
    assert_eq!(outcome.status, TransactionQueueDemoteStatus::Demoted);
    assert_eq!(outcome.entry.unwrap().last_block_number, 33);
}

#[test]
fn ordered_hashes_plan_reports_completion_state() {
    let mut queue = TransactionQueue::new(100);
    queue.insert(entry(1, 1, 5, 1), true).unwrap();
    queue.insert(entry(1, 2, 6, 2), true).unwrap();
    queue.insert(entry(2, 1, 4, 3), true).unwrap();

    let partial = queue.ordered_hashes_plan(2);
    assert_eq!(
        partial.hashes,
        vec![H256::from([1; 32]), H256::from([2; 32])]
    );
    assert!(!partial.complete);
    assert_eq!(partial.requested_count, 2);

    let all = queue.ordered_hashes_plan(10);
    assert!(all.complete);
    assert_eq!(
        all.hashes,
        vec![
            H256::from([1; 32]),
            H256::from([2; 32]),
            H256::from([3; 32])
        ]
    );
}

#[test]
fn block_finalized_and_purge_account_plans_return_removed_lists() {
    let mut queue = TransactionQueue::new(100);
    queue.insert(entry(1, 1, 1, 1), false).unwrap();
    assert_eq!(
        queue.block_finalized_plan(12).removed_hashes,
        vec![H256::from([1; 32])]
    );

    queue.insert(entry(1, 1, 5, 1), true).unwrap();
    queue.insert(entry(1, 2, 6, 2), true).unwrap();
    queue.insert(entry(2, 1, 4, 3), true).unwrap();
    assert_eq!(
        queue
            .purge_account_plan(H160::from([1; 20]), U256::from(2u8))
            .removed_hashes,
        vec![H256::from([1; 32])]
    );
}

#[test]
fn purge_accounts_plan_removes_hashes_for_multiple_facts() {
    let mut queue = TransactionQueue::new(100);
    queue.insert(entry(1, 1, 5, 1), true).unwrap();
    queue.insert(entry(1, 2, 6, 2), true).unwrap();
    queue.insert(entry(2, 1, 7, 3), true).unwrap();
    queue.insert(entry(2, 3, 8, 4), true).unwrap();

    let plan = queue.purge_accounts_plan(&[
        TransactionQueueAccountNonceFact {
            sender: H160::from([1; 20]),
            account_found: true,
            account_nonce: U256::from(2u8),
        },
        TransactionQueueAccountNonceFact {
            sender: H160::from([2; 20]),
            account_found: true,
            account_nonce: U256::from(3u8),
        },
        TransactionQueueAccountNonceFact {
            sender: H160::from([3; 20]),
            account_found: false,
            account_nonce: U256::zero(),
        },
    ]);

    assert_eq!(
        plan.removed_hashes,
        vec![H256::from([1; 32]), H256::from([3; 32])]
    );
    assert!(!queue.contains(H256::from([1; 32])));
    assert!(!queue.contains(H256::from([3; 32])));
    assert!(queue.contains(H256::from([2; 32])));
    assert!(queue.contains(H256::from([4; 32])));
    assert!(queue.is_transaction_known(H256::from([1; 32])));
}

#[test]
fn purge_accounts_plan_is_idempotent_for_duplicate_facts() {
    let mut queue = TransactionQueue::new(100);
    queue.insert(entry(1, 1, 5, 1), true).unwrap();
    queue.insert(entry(1, 2, 6, 2), true).unwrap();

    let plan = queue.purge_accounts_plan(&[
        TransactionQueueAccountNonceFact {
            sender: H160::from([1; 20]),
            account_found: true,
            account_nonce: U256::from(3u8),
        },
        TransactionQueueAccountNonceFact {
            sender: H160::from([1; 20]),
            account_found: true,
            account_nonce: U256::from(3u8),
        },
    ]);

    assert_eq!(
        plan.removed_hashes,
        vec![H256::from([1; 32]), H256::from([2; 32])]
    );
}

#[test]
fn expires_non_proposable_transactions_after_finalized_block_limit() {
    let mut queue = TransactionQueue::new(100);
    queue.insert(entry(1, 1, 1, 1), false).unwrap();

    assert!(queue.block_finalized(11).is_empty());
    assert_eq!(queue.block_finalized(12), vec![H256::from([1; 32])]);
    assert!(!queue.contains(H256::from([1; 32])));
}

#[test]
fn gas_price_threshold_uses_proposable_gas_only() {
    let mut queue = TransactionQueue::new(100);
    queue.insert(entry(1, 1, 5, 1), true).unwrap();
    queue.insert(entry(2, 1, 7, 2), true).unwrap();
    queue.insert(entry(3, 1, 100, 3), false).unwrap();

    assert_eq!(queue.min_gas_price_for_block_inclusion(150), U256::from(6));
    assert_eq!(queue.min_gas_price_for_block_inclusion(300), U256::one());
}

#[test]
fn queued_transactions_return_canonical_payloads() {
    let mut queue = TransactionQueue::new(100);
    queue.insert(entry(1, 1, 5, 1), true).unwrap();
    queue.insert(entry(2, 1, 7, 2), true).unwrap();

    let ordered = queue.ordered_transactions(2);
    assert_eq!(ordered[0].hash, H256::from([2; 32]));
    assert_eq!(ordered[0].rlp, vec![2; 4]);
    assert_eq!(
        queue.transaction(H256::from([1; 32])).unwrap().rlp,
        vec![1; 4]
    );

    let groups = queue.all_transaction_groups();
    assert_eq!(groups.len(), 2);
    assert!(groups.iter().any(|group| group[0].rlp == vec![1; 4]));
    assert!(groups.iter().any(|group| group[0].rlp == vec![2; 4]));
}

#[test]
fn known_transaction_cache_uses_legacy_fifo_eviction() {
    let mut queue = TransactionQueue::new(5);
    for hash in 1..=10 {
        assert!(queue.mark_transaction_known(H256::from([hash; 32])));
    }
    assert!(!queue.mark_transaction_known(H256::from([1; 32])));
    assert!(queue.is_transaction_known(H256::from([1; 32])));

    assert!(queue.mark_transaction_known(H256::from([11; 32])));
    assert!(!queue.is_transaction_known(H256::from([1; 32])));
    assert!(queue.is_transaction_known(H256::from([2; 32])));
    assert!(queue.is_transaction_known(H256::from([11; 32])));
}

#[test]
fn insert_and_expiry_update_known_transaction_cache() {
    let mut queue = TransactionQueue::new(100);
    let hash = H256::from([1; 32]);

    queue.insert(entry(1, 1, 1, 1), false).unwrap();
    assert!(queue.is_transaction_known(hash));

    queue.block_finalized(12);
    assert!(!queue.contains(hash));
    assert!(!queue.is_transaction_known(hash));
}

#[cfg(target_os = "linux")]
mod benchmark;

#[test]
fn ordering_rechecks_prices_and_sender_ties_at_every_nonce() {
    let mut queue = TransactionQueue::new(100);
    for (sender, prices) in [(1, [5, 0, 9]), (2, [7, 5, 2]), (3, [5, 5, 1])] {
        for (nonce, price) in prices.into_iter().enumerate() {
            let id = sender * 10 + nonce as u8;
            queue
                .insert(entry(sender, nonce as u64, price, id), true)
                .unwrap();
        }
    }
    let expected = [20, 10, 21, 30, 31, 22, 32, 11, 12].map(|id| H256::from([id; 32]));
    for count in 0..=10 {
        let plan = queue.ordered_hashes_plan(count);
        let size = if count == 0 { 9 } else { count.min(9) as usize };
        assert_eq!(plan.hashes, expected[..size]);
        assert_eq!(plan.complete, count >= 9);
    }
}

#[test]
fn known_hash_precedes_sender_overflow_and_replacement() {
    let mut queue = TransactionQueue::new(20);
    let original = entry(1, 1, 1, 1);
    queue.insert(original.clone(), true).unwrap();
    assert_eq!(
        queue.insert(original.clone(), true).unwrap().status,
        TransactionQueueInsertStatus::Known
    );
    assert_eq!(
        queue.insert(entry(1, 1, 2, 2), true).unwrap().status,
        TransactionQueueInsertStatus::Overflow
    );
    assert_eq!(queue.ordered_transactions(2), vec![original]);
}

#[test]
fn proposer_rotation_breaks_only_equal_price_ties() {
    let mut queue = TransactionQueue::new(100);
    assert!(queue.proposal_transactions(3, 1).is_empty());
    for (sender, prices) in [(1, [5, 9]), (2, [7, 5]), (3, [5, 1])] {
        for (nonce, price) in prices.into_iter().enumerate() {
            queue
                .insert(
                    entry(sender, nonce as u64, price, sender * 10 + nonce as u8),
                    true,
                )
                .unwrap();
        }
    }
    for (rotation, order) in [
        (0, [20, 10, 11, 21]),
        (1, [20, 21, 30, 10]),
        (5, [20, 30, 10, 11]),
    ] {
        let selected = queue.proposal_transactions(4, rotation);
        assert_eq!(
            selected.iter().map(|entry| entry.hash).collect::<Vec<_>>(),
            order.map(H256::repeat_byte)
        );
    }
    assert_eq!(
        queue.ordered_transactions(4),
        queue.proposal_transactions(4, 0)
    );
}

#[test]
fn signed_facts_do_not_survive_queue_replacement_or_demotion() {
    let mut queue = TransactionQueue::new(100);
    let tx = entry(1, 1, 10, 1);
    let hash = tx.hash;
    queue.insert(tx.clone(), true).unwrap();
    assert_eq!(queue.signed_proposal_facts(hash, &tx.rlp), None);
    queue.mark_signed_decode(hash);
    assert_eq!(
        queue.signed_proposal_facts(hash, &tx.rlp),
        Some((tx.nonce, tx.sender))
    );
    assert_eq!(queue.signed_proposal_facts(hash, &[0xfe, 0xed]), None);
    assert_eq!(queue.signed_proposal_facts(H256::zero(), &tx.rlp), None);
    queue.demote(hash, 33);
    assert_eq!(queue.signed_proposal_facts(hash, &tx.rlp), None);
    queue.erase_plan(hash);
    queue.insert(tx.clone(), true).unwrap();
    assert!(queue.is_proposable(hash));
    assert_eq!(queue.signed_proposal_facts(hash, &tx.rlp), None);
}
