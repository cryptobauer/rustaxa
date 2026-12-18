use super::*;

fn insert(queue: &mut TransactionQueue, sender: u64, nonce: u64, id: u64) {
    queue
        .insert(
            TransactionQueueEntry {
                sender: H160::from_low_u64_be(sender),
                hash: H256::from_low_u64_be(id),
                nonce: nonce.into(),
                gas_price: id.into(),
                gas: 21_000,
                data_size: 0,
                rlp: id.to_be_bytes().to_vec(),
                last_block_number: 0,
            },
            true,
        )
        .unwrap();
}

fn pick(q: &mut TransactionQueue, peers: &[&PeerKnowledge], n: usize) -> Vec<u64> {
    q.gossip_groups(n, false, peers)
        .into_iter()
        .flatten()
        .map(|e| e.hash.to_low_u64_be())
        .collect()
}

#[test]
fn full_known_window_reaches_unseen_tail_without_increasing_the_budget() {
    let mut q = TransactionQueue::new(200_000);
    let mut p = PeerKnowledge::default();
    for i in 1..=5502 {
        insert(&mut q, 1, i, i);
        if i <= 5500 {
            p.insert(H256::from_low_u64_be(i).0);
        }
    }
    assert!(pick(&mut q, &[&p], 5500).is_empty());
    assert_eq!(pick(&mut q, &[&p], 5500), [5501, 5502]);
    // A failed send leaves the hash unknown. Other lanes retain independent progress.
    assert_eq!(pick(&mut q, &[&p], 5500), [5501, 5502]);
    assert_eq!(q.gossip_groups(2, true, &[])[0][0].nonce, U256::one());
    p.remove(&H256::from_low_u64_be(1).0);
    assert_eq!(pick(&mut q, &[&p], 1), [1]);
}

#[test]
fn lagging_or_replaced_session_keeps_its_first_unknown_nonce() {
    let mut q = TransactionQueue::new(1000);
    let mut fast = PeerKnowledge::default();
    let mut slow = PeerKnowledge::default();
    for i in 1..=8 {
        insert(&mut q, 1, i, i);
        fast.insert(H256::from_low_u64_be(i).0);
        if i != 2 {
            slow.insert(H256::from_low_u64_be(i).0);
        }
    }
    assert_eq!(pick(&mut q, &[&fast, &slow], 2), [2]);
    assert_eq!(pick(&mut q, &[&fast, &slow], 2), [2, 3]);
    slow.insert(H256::from_low_u64_be(2).0);
    assert!(pick(&mut q, &[&fast, &slow], 2).is_empty());
    assert_eq!(pick(&mut q, &[&fast, &PeerKnowledge::default()], 2), [1, 2]);
}

#[test]
fn late_nonce_gap_and_replacement_reset_only_the_affected_sender() {
    let mut q = TransactionQueue::new(1000);
    let mut p = PeerKnowledge::default();
    for id in [1, 3, 4, 5] {
        insert(&mut q, 1, id, id);
        p.insert(H256::from_low_u64_be(id).0);
    }
    insert(&mut q, 2, 1, 6);
    assert_eq!(pick(&mut q, &[&p], 5), [6]);
    insert(&mut q, 1, 2, 2);
    assert_eq!(pick(&mut q, &[&p], 3), [2, 6]);
    insert(&mut q, 1, 1, 7);
    assert_eq!(pick(&mut q, &[&p], 3), [7, 2, 6]);
    assert!(q.erase(H256::from_low_u64_be(7)));
    assert_eq!(pick(&mut q, &[&p], 2), [2, 6]);
}
