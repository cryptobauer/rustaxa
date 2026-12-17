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

#[test]
fn mutation_rejects_a_branch_below_a_complete_key_extension() {
    let store = MemoryStore::default();
    let mut compact_buffer = [0; 33];
    let compact = encode_compact(&[0; 64], false, &mut compact_buffer);
    let mut physical_branch = RlpStream::new_list(16);
    for _ in 0..16 {
        physical_branch.append_empty_data();
    }
    let mut canonical_branch = RlpStream::new_list(17);
    for _ in 0..17 {
        canonical_branch.append_empty_data();
    }
    let mut physical_root = RlpStream::new_list(2);
    physical_root
        .append(&compact.as_ref())
        .append_raw(&physical_branch.out(), 1);
    let mut canonical_root = RlpStream::new_list(2);
    canonical_root
        .append(&compact.as_ref())
        .append_raw(&canonical_branch.out(), 1);
    let root = keccak256(&canonical_root.out());
    store
        .nodes
        .borrow_mut()
        .insert(root, physical_root.out().to_vec());

    let mut trie = IncrementalTrie::new(&store, "nodes", TrieSchema::Storage, root);
    assert!(matches!(
        trie.put([0; 32], vec![1]),
        Err(ConcreteReadError::Corrupt(reason)) if reason == "physical branch extends past a complete key"
    ));
    let mut trie = IncrementalTrie::new(&store, "nodes", TrieSchema::Storage, root);
    assert!(matches!(
        trie.delete([0; 32]),
        Err(ConcreteReadError::Corrupt(reason)) if reason == "physical branch extends past a complete key"
    ));
}
