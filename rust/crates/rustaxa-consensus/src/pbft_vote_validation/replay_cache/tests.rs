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
