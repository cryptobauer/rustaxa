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
    let sibling = decode_hash("1b174252b29aa58b9c5446f818d6a89f1987b3502d5ec8fc0bb0807433eaaf15");
    store
        .nodes
        .borrow_mut()
        .insert(sibling, rlp::encode(&sibling.as_slice()).to_vec());
    let root = decode_hash(step["root"].as_str().unwrap());
    let mut trie = IncrementalTrie::new(&store, "nodes", TrieSchema::Storage, root);
    let deleted = decode_hash(step["key"].as_str().unwrap());
    assert!(trie.delete(deleted).is_err());
}

fn decode_hash(hexadecimal: &str) -> [u8; 32] {
    hex::decode(hexadecimal).unwrap().try_into().unwrap()
}
