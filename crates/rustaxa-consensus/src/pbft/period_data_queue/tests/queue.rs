//! Checks period ordering, visibility, certificate selection and cleanup.

use super::*;

fn push(
    queue: &mut PeriodDataQueue,
    id: u64,
    period: u64,
    max_size: u64,
    cert_votes: usize,
) -> bool {
    let previous_cert_vote_rlps = if id.is_multiple_of(2) {
        vec![vec![id as u8, 0xc0]]
    } else {
        Vec::new()
    };
    let current_block_cert_vote_rlps = (0..cert_votes)
        .map(|idx| vec![id as u8, 0xd0 + idx as u8])
        .collect();
    queue
        .push(PeriodDataQueuePushRequest {
            entry: PeriodDataQueueEntryRef {
                period_data_rlp: vec![id as u8],
                source_peer_id: [id as u8; 64],
                sync_generation: id,
                period,
                block_hash: H256::from_low_u64_be(id),
                prev_block_hash: H256::from_low_u64_be(id + 1000),
                pivot_hash: H256::from_low_u64_be(id + 2000),
                final_chain_hash: H256::from_low_u64_be(id + 2500),
                reward_vote_hashes: vec![H256::from_low_u64_be(id + 2600)],
                pillar_vote_rlps: vec![vec![id as u8, 0xa0]],
                transaction_rlps: vec![vec![id as u8, 0xb0]],
                previous_cert_vote_rlps,
                dag_transaction_hashes: vec![H256::from_low_u64_be(id + 3000)],
                period_data_transaction_hashes: vec![H256::from_low_u64_be(id + 4000)],
                period_data_transaction_identities: vec![PeriodDataQueueTransactionIdentity {
                    input_index: 3,
                    hash: H256::from_low_u64_be(id + 4000),
                    transaction_nonce: [id as u8; 32],
                    sender: [id as u8; 20],
                }],
                previous_cert_votes_present: id.is_multiple_of(2),
                previous_cert_first_vote_has_weight: id.is_multiple_of(3),
                pillar_votes_present: id.is_multiple_of(5),
                extra_data_present: id.is_multiple_of(7),
                extra_data_pillar_block_hash_present: id.is_multiple_of(7) && id.is_multiple_of(11),
            },
            max_pbft_size: max_size,
            current_block_cert_vote_rlps,
        })
        .unwrap()
        .accepted
}

#[test]
fn push_accepts_sequential_periods_and_rejects_gaps() {
    let mut queue = PeriodDataQueue::new();

    assert!(push(&mut queue, 1, 1, 0, 1));
    assert_eq!(queue.period(), 1);
    assert!(!push(&mut queue, 2, 3, 0, 1));
    assert_eq!(queue.period(), 1);
    assert!(push(&mut queue, 3, 2, 0, 1));
    assert_eq!(queue.period(), 2);
}

#[test]
fn push_accepts_empty_queue_backfill_period() {
    let mut queue = PeriodDataQueue::new();

    assert!(push(&mut queue, 2, 2, 0, 1));
    assert_eq!(queue.period(), 2);
}

#[test]
fn accepted_push_clears_existing_entries_when_chain_advances() {
    let mut queue = PeriodDataQueue::new();

    assert!(push(&mut queue, 2, 2, 0, 1));
    let queued_entry = queue.last_entry().unwrap();
    let rejected = queue
        .push(PeriodDataQueuePushRequest {
            entry: PeriodDataQueueEntryRef {
                period: 5,
                ..queued_entry.clone()
            },
            max_pbft_size: 3,
            current_block_cert_vote_rlps: vec![vec![5, 0xd0]],
        })
        .unwrap();
    assert!(!rejected.accepted);
    assert!(!rejected.clear_existing);
    assert_eq!(rejected.expected_next_period, 4);
    assert_eq!(rejected.actual_period, 5);
    assert_eq!(queue.period(), 2);
    assert_eq!(queue.size(), 1);
    assert_eq!(queue.last_entry().unwrap(), queued_entry);
    assert_eq!(
        queue.certified_front().unwrap().cert_vote_rlps,
        vec![vec![2, 0xd0]]
    );

    let outcome = queue
        .push(PeriodDataQueuePushRequest {
            entry: PeriodDataQueueEntryRef {
                period_data_rlp: vec![4],
                source_peer_id: [4; 64],
                sync_generation: 4,
                period: 4,
                block_hash: H256::from_low_u64_be(4),
                prev_block_hash: H256::from_low_u64_be(1004),
                pivot_hash: H256::from_low_u64_be(2004),
                final_chain_hash: H256::from_low_u64_be(2504),
                reward_vote_hashes: vec![H256::from_low_u64_be(2604)],
                pillar_vote_rlps: vec![vec![4, 0xa0]],
                transaction_rlps: vec![vec![4, 0xb0]],
                previous_cert_vote_rlps: vec![vec![4, 0xc0]],
                dag_transaction_hashes: vec![H256::from_low_u64_be(3004)],
                period_data_transaction_hashes: vec![H256::from_low_u64_be(4004)],
                period_data_transaction_identities: vec![PeriodDataQueueTransactionIdentity {
                    input_index: 0,
                    hash: H256::from_low_u64_be(4004),
                    transaction_nonce: [4; 32],
                    sender: [4; 20],
                }],
                previous_cert_votes_present: true,
                previous_cert_first_vote_has_weight: false,
                pillar_votes_present: true,
                extra_data_present: true,
                extra_data_pillar_block_hash_present: false,
            },
            max_pbft_size: 3,
            current_block_cert_vote_rlps: vec![vec![4, 0xd0]],
        })
        .unwrap();

    assert!(outcome.accepted);
    assert!(outcome.clear_existing);
    assert_eq!(outcome.expected_next_period, 4);
    assert_eq!(outcome.actual_period, 4);
    assert_eq!(outcome.current_period, 4);
    assert_eq!(outcome.effective_size, 1);
    assert_eq!(queue.period(), 4);
    assert_eq!(queue.syncing_period(3), 4);
    assert_eq!(
        queue.last_block_hash_or_chain(4, H256::from_low_u64_be(99)),
        H256::from_low_u64_be(4)
    );
    assert_eq!(
        queue.last_entry().unwrap().block_hash,
        H256::from_low_u64_be(4)
    );
    assert_eq!(
        queue.last_entry().unwrap().block_hash,
        H256::from_low_u64_be(4)
    );
    assert_eq!(
        queue.last_entry().unwrap().prev_block_hash,
        H256::from_low_u64_be(1004)
    );
    assert_eq!(
        queue.last_entry().unwrap().pivot_hash,
        H256::from_low_u64_be(2004)
    );
    assert_eq!(
        queue.last_entry().unwrap().final_chain_hash,
        H256::from_low_u64_be(2504)
    );
    assert_eq!(
        queue.last_entry().unwrap().dag_transaction_hashes,
        vec![H256::from_low_u64_be(3004)]
    );
    assert_eq!(
        queue.last_entry().unwrap().pillar_vote_rlps,
        vec![vec![4, 0xa0]]
    );
    assert_eq!(
        queue.last_entry().unwrap().transaction_rlps,
        vec![vec![4, 0xb0]]
    );
    assert_eq!(
        queue.last_entry().unwrap().previous_cert_vote_rlps,
        vec![vec![4, 0xc0]]
    );
    assert_eq!(
        queue.last_entry().unwrap().period_data_transaction_hashes,
        vec![H256::from_low_u64_be(4004)]
    );
    assert_eq!(
        queue
            .last_entry()
            .unwrap()
            .period_data_transaction_identities,
        vec![PeriodDataQueueTransactionIdentity {
            input_index: 0,
            hash: H256::from_low_u64_be(4004),
            transaction_nonce: [4; 32],
            sender: [4; 20]
        }]
    );
    assert!(queue.last_entry().unwrap().previous_cert_votes_present);
    assert!(
        !queue
            .last_entry()
            .unwrap()
            .previous_cert_first_vote_has_weight
    );
    assert!(queue.last_entry().unwrap().pillar_votes_present);
    assert!(queue.last_entry().unwrap().extra_data_present);
    assert!(
        !queue
            .last_entry()
            .unwrap()
            .extra_data_pillar_block_hash_present
    );
    assert_eq!(queue.size(), 1);
}

#[test]
fn size_hides_tail_without_last_block_cert_votes() {
    let mut queue = PeriodDataQueue::new();

    assert!(push(&mut queue, 1, 1, 0, 0));
    assert_eq!(queue.size(), 0);
    assert!(!queue.is_empty());

    assert!(push(&mut queue, 2, 2, 0, 0));
    assert_eq!(queue.size(), 1);
}

#[test]
fn pop_selects_next_entry_cert_votes_before_last_cert_votes() {
    let mut queue = PeriodDataQueue::new();
    assert!(push(&mut queue, 11, 1, 0, 1));
    assert!(push(&mut queue, 22, 2, 0, 1));

    let first = queue.pop().unwrap();
    assert_eq!(first.source_peer_id, [11; 64]);
    assert_eq!(first.period_data_rlp, vec![11]);
    assert_eq!(first.entry_period, 1);
    assert_eq!(first.block_hash, H256::from_low_u64_be(11));
    assert_eq!(first.prev_block_hash, H256::from_low_u64_be(1011));
    assert_eq!(first.pivot_hash, H256::from_low_u64_be(2011));
    assert_eq!(first.final_chain_hash, H256::from_low_u64_be(2511));
    assert_eq!(first.reward_vote_hashes, vec![H256::from_low_u64_be(2611)]);
    assert_eq!(first.pillar_vote_rlps, vec![vec![11, 0xa0]]);
    assert_eq!(first.transaction_rlps, vec![vec![11, 0xb0]]);
    assert_eq!(first.cert_vote_rlps, vec![vec![22, 0xc0]]);
    assert!(first.previous_cert_vote_rlps.is_empty());
    assert_eq!(
        first.dag_transaction_hashes,
        vec![H256::from_low_u64_be(3011)]
    );
    assert_eq!(
        first.period_data_transaction_hashes,
        vec![H256::from_low_u64_be(4011)]
    );
    assert_eq!(first.period_data_transaction_identities.len(), 1);
    assert_eq!(
        first.period_data_transaction_identities[0],
        PeriodDataQueueTransactionIdentity {
            input_index: 3,
            hash: H256::from_low_u64_be(4011),
            transaction_nonce: [11; 32],
            sender: [11; 20],
        }
    );
    assert!(!first.previous_cert_votes_present);
    assert!(!first.previous_cert_first_vote_has_weight);
    assert!(!first.pillar_votes_present);
    assert!(!first.extra_data_present);
    assert!(!first.extra_data_pillar_block_hash_present);
    assert!(!first.use_last_block_cert_votes);
    assert_eq!(queue.period(), 2);

    let second = queue.pop().unwrap();
    assert_eq!(second.period_data_rlp, vec![22]);
    assert_eq!(second.source_peer_id, [22; 64]);
    assert!(second.previous_cert_votes_present);
    assert_eq!(second.cert_vote_rlps, vec![vec![22, 0xd0]]);
    assert_eq!(second.previous_cert_vote_rlps, vec![vec![22, 0xc0]]);
    assert!(!second.previous_cert_first_vote_has_weight);
    assert!(!second.pillar_votes_present);
    assert!(!second.extra_data_present);
    assert!(!second.extra_data_pillar_block_hash_present);
    assert!(second.use_last_block_cert_votes);
    assert_eq!(queue.period(), 0);
    assert!(queue.is_empty());
}

#[test]
fn pop_preserves_zero_peer_identity_for_database_replay() {
    let mut queue = PeriodDataQueue::new();
    assert!(push(&mut queue, 0, 1, 0, 1));

    let popped = queue.pop().expect("queued replay payload pops");

    assert_eq!(popped.source_peer_id, [0; 64]);
}

#[test]
fn clean_old_data_removes_older_entries_and_preserves_queue_state() {
    let mut queue = PeriodDataQueue::new();
    assert!(push(&mut queue, 5, 5, 4, 1));
    assert!(push(&mut queue, 6, 6, 4, 1));

    let removed = queue.clean_old_data(6);

    assert_eq!(removed, 1);
    assert_eq!(queue.period(), 6);
    assert_eq!(queue.syncing_period(8), 8);
    assert_eq!(
        queue.last_block_hash_or_chain(6, H256::from_low_u64_be(99)),
        H256::from_low_u64_be(6)
    );
    assert_eq!(
        queue.last_block_hash_or_chain(7, H256::from_low_u64_be(99)),
        H256::from_low_u64_be(99)
    );
    assert_eq!(
        queue.last_entry().unwrap().block_hash,
        H256::from_low_u64_be(6)
    );
}

#[test]
fn clear_resets_all_state_and_pop_empty_errors() {
    let mut queue = PeriodDataQueue::new();
    assert!(push(&mut queue, 1, 1, 0, 1));

    queue.clear();

    assert_eq!(queue.period(), 0);
    assert_eq!(queue.syncing_period(7), 7);
    assert_eq!(
        queue.last_block_hash_or_chain(1, H256::from_low_u64_be(99)),
        H256::from_low_u64_be(99)
    );
    assert!(queue.is_empty());
    assert_eq!(queue.size(), 0);
    let err = queue.pop().unwrap_err().to_string();
    assert!(err.contains("empty period data queue"));
}
