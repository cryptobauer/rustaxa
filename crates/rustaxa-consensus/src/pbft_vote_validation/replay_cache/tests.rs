//! Checks that rollback restores the original eviction order.

use super::*;

#[test]
fn replay_cache_preserves_legacy_fifo_eviction_shape() {
    let mut cache = PbftVoteReplayCache::new(2, 1);
    let a = H256::from_low_u64_be(1);
    let b = H256::from_low_u64_be(2);
    let c = H256::from_low_u64_be(3);

    assert!(cache.insert(a));
    assert!(!cache.insert(a));
    assert!(cache.insert(b));
    assert!(cache.insert(c));

    assert!(!cache.contains(a));
    assert!(cache.contains(b));
    assert!(cache.contains(c));
    assert_eq!(cache.len(), 2);
}

#[test]
fn rollback_restores_fifo_order_after_eviction() {
    for capacity in [0, 1, 3] {
        let mut cache = PbftVoteReplayCache::new(capacity, 3);
        for hash in 1..=capacity {
            cache.insert(H256::from_low_u64_be(hash as u64));
        }
        let previous = cache.expiration.clone();
        for hash in [1, 4] {
            let incoming = H256::from_low_u64_be(hash);
            let checkpoint = cache.checkpoint_insert(incoming);
            cache.insert(incoming);
            cache.restore_insert(checkpoint);
            assert_eq!(cache.expiration, previous);
            assert_eq!(cache.hashes, previous.iter().copied().collect());
        }
    }
}
