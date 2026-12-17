use super::*;

#[test]
fn branch_rejects_a_complete_key_prefix_before_child_resolution() {
    let store = MemoryStore::default();
    let mut physical = RlpStream::new_list(16);
    for _ in 0..16 {
        physical.append_empty_data();
    }
    let raw = physical.out().to_vec();
    let mut canonical = RlpStream::new_list(17);
    for _ in 0..17 {
        canonical.append_empty_data();
    }
    let root = keccak256(&canonical.out());
    store.nodes.borrow_mut().insert(root, raw);
    assert!(resolve_hash(&store, "nodes", TrieSchema::Storage, root, &[0; 63]).is_ok());
    assert!(matches!(
        resolve_hash(&store, "nodes", TrieSchema::Storage, root, &[0; 64]),
        Err(ConcreteReadError::Corrupt(reason)) if reason == "physical branch extends past a complete key"
    ));
    let mut invalid_child = RlpStream::new_list(16);
    invalid_child.append(&1u8);
    for _ in 1..16 {
        invalid_child.append_empty_data();
    }
    let raw = invalid_child.out().to_vec();
    let bad_root = keccak256(&raw);
    store.nodes.borrow_mut().insert(bad_root, raw);
    assert!(matches!(
        resolve_hash(&store, "nodes", TrieSchema::Storage, bad_root, &[0; 64]),
        Err(ConcreteReadError::Corrupt(reason)) if reason == "physical branch extends past a complete key"
    ));
}
