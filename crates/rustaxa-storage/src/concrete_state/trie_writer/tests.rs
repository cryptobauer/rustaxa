use std::cell::RefCell;
use std::collections::BTreeMap;

use super::*;

#[derive(Default)]
struct MemoryStore {
    nodes: RefCell<BTreeMap<[u8; 32], Vec<u8>>>,
    values: RefCell<BTreeMap<[u8; 32], Vec<u8>>>,
}

impl TrieWriteStore for MemoryStore {
    fn node(&self, _column: &str, hash: [u8; 32]) -> Result<Option<Vec<u8>>, ConcreteReadError> {
        Ok(self.nodes.borrow().get(&hash).cloned())
    }

    fn value(&self, key: [u8; 32]) -> Result<Option<Vec<u8>>, ConcreteReadError> {
        Ok(self.values.borrow().get(&key).cloned())
    }
}

#[test]
fn authenticates_surviving_hashed_sibling_before_branch_collapse() {
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("../../../tests/fixtures/public.json")).unwrap();
    let step = &fixture["node_history"][2];
    let store = MemoryStore::default();
    for (hash, node) in step["nodes"].as_object().unwrap() {
        store.nodes.borrow_mut().insert(
            decode_hash(hash),
            hex::decode(node.as_str().unwrap()).unwrap(),
        );
    }
    for (key, value) in step["values"].as_object().unwrap() {
        store.values.borrow_mut().insert(
            decode_hash(key),
            hex::decode(value.as_str().unwrap()).unwrap(),
        );
    }
    let root = decode_hash(step["root"].as_str().unwrap());
    resolve_hash(&store, "nodes", TrieSchema::Storage, root, &[]).unwrap();
    let sibling = decode_hash("1b174252b29aa58b9c5446f818d6a89f1987b3502d5ec8fc0bb0807433eaaf15");
    store
        .nodes
        .borrow_mut()
        .insert(sibling, rlp::encode(&sibling.as_slice()).to_vec());
    let mut trie = IncrementalTrie::new(&store, "nodes", TrieSchema::Storage, root);
    let deleted = decode_hash(step["key"].as_str().unwrap());
    assert!(trie.delete(deleted).is_err());
}

fn decode_hash(hexadecimal: &str) -> [u8; 32] {
    hex::decode(hexadecimal).unwrap().try_into().unwrap()
}

#[test]
fn account_leaf_checks_selected_version_and_hash_hint() {
    let store = MemoryStore::default();
    let key = [0xab; 32];
    let value = hex::decode("c9018200028200030480").unwrap();
    let mut trie = IncrementalTrie::new(
        &store,
        "nodes",
        TrieSchema::Account,
        super::super::codec::empty_trie_root(),
    );
    trie.put(key, value.clone()).unwrap();
    let commit = trie.commit().unwrap();
    store.nodes.borrow_mut().extend(commit.nodes);
    store.values.borrow_mut().insert(key, value.clone());
    let load = || resolve_hash(&store, "nodes", TrieSchema::Account, commit.root, &[]);
    assert!(matches!(load(),Ok(Node::Leaf { value: loaded, .. }) if value == loaded));
    store
        .values
        .borrow_mut()
        .insert(key, hex::decode("c9028200028200030480").unwrap());
    assert_eq!(
        load().err(),
        Some(corrupt("physical leaf hash hint differs from its value"))
    );
    store
        .values
        .borrow_mut()
        .insert(key, hex::decode("c50080808080").unwrap());
    assert_eq!(
        load().err(),
        Some(corrupt("non-canonical FinalChain nonce with leading zero"))
    );
    store.values.borrow_mut().insert(key, value);
    let physical = store.nodes.borrow()[&commit.root].clone();
    store.nodes.borrow_mut().insert([0xac; 32], physical);
    assert_eq!(
        resolve_hash(&store, "nodes", TrieSchema::Account, [0xac; 32], &[]).err(),
        Some(corrupt(
            "loaded trie node bytes do not match their hash key"
        ))
    );
}

#[test]
fn authenticated_storage_matches_commit_at_inline_boundary() {
    for length in [1, 8, 9, 27, 28, 29, 30, 32] {
        let store = MemoryStore::default();
        let mut trie = IncrementalTrie::new(
            &store,
            "nodes",
            TrieSchema::Storage,
            super::super::codec::empty_trie_root(),
        );
        for last in [0x10, 0x11, 0x20] {
            let mut key = [0xab; 32];
            key[31] = last;
            let value = vec![last; length];
            store.values.borrow_mut().insert(key, value.clone());
            trie.put(key, value).unwrap();
        }
        let commit = trie.commit().unwrap();
        store.nodes.borrow_mut().extend(commit.nodes);
        let mut reopened = IncrementalTrie::new(&store, "nodes", TrieSchema::Storage, commit.root);
        let mut key = [0xab; 32];
        key[31] = 0x11;
        reopened.put(key, vec![0x11; length]).unwrap();
        assert_eq!(reopened.commit().unwrap().root, commit.root);
    }
}

#[test]
fn sparse_branch_preserves_sibling_fields_and_canonical_value_slot() {
    let mut children = empty_children();
    children[1] = Node::Hash([0xab; 32]);
    children[14] = Node::Hash([0xcd; 32]);
    let branch = Node::Branch(Box::new(children));
    let mut physical = vec![0xf8, 0x50, 0x80, 0xa0];
    physical.extend([0xab; 32]);
    physical.extend([0x80; 12]);
    physical.push(0xa0);
    physical.extend([0xcd; 32]);
    physical.push(0x80);
    let mut canonical = physical.clone();
    canonical[1] = 0x51;
    canonical.push(0x80);
    let root = keccak256(&canonical);
    for schema in [TrieSchema::Storage, TrieSchema::Account] {
        let mut writes = Vec::new();
        let encoded = encode_node(schema, &branch, true, &mut writes).unwrap();
        assert_eq!(encoded.hash, Some(root));
        assert_eq!(encoded.physical_field, physical);
        assert_eq!(writes, vec![(root, physical.clone())]);
    }
}
