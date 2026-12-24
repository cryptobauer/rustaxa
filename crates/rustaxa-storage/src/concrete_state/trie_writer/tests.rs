use std::cell::RefCell;
use std::collections::BTreeMap;

use super::*;
mod boundary;

#[derive(Default)]
struct MemoryStore {
    projection: Option<ProjectionBranches>,
    nodes: RefCell<BTreeMap<[u8; 32], Vec<u8>>>,
    values: RefCell<BTreeMap<[u8; 32], Vec<u8>>>,
}

impl TrieWriteStore for MemoryStore {
    fn projection(&self) -> Option<&ProjectionBranches> {
        self.projection.as_ref()
    }
    fn node<'a>(
        &'a self,
        _column: &str,
        hash: &'a [u8; 32],
    ) -> Result<Option<std::borrow::Cow<'a, [u8]>>, ConcreteReadError> {
        Ok(self
            .nodes
            .borrow()
            .get(hash)
            .cloned()
            .map(std::borrow::Cow::Owned))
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
    for projection in [None, Some(ProjectionBranches::default())] {
        check_account_leaf(MemoryStore {
            projection,
            ..Default::default()
        });
    }
}

fn check_account_leaf(store: MemoryStore) {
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
    assert!(
        matches!(load(),Ok(Node::Leaf { value: loaded, .. }) if value.as_slice() == loaded.as_ref())
    );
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
        let encoded = encode_node(None, schema, &branch, true, &mut writes).unwrap();
        assert_eq!(encoded.hash(), Some(root));
        assert_eq!(encoded, Encoded::Reference(root));
        assert_eq!(writes, vec![(root, physical.clone())]);
    }
}

#[test]
fn short_nodes_match_stream_fields_and_hash_boundaries() {
    for size in [1, 8, 9, 27, 28, 55, 56, 256] {
        let value = vec![0x81; size];
        let leaf = Node::Leaf {
            part: LeafPath::pack(&[]),
            value: value.clone().into_boxed_slice(),
        };
        let commitment = rlp::encode(&value.as_slice());
        let mut stream = RlpStream::new_list(2);
        stream.append(&0x20u8).append(&commitment.as_ref());
        let canonical = stream.out();
        if matches!(size, 27 | 28) {
            assert_eq!(canonical.len(), size + 4);
        }
        for root in [false, true] {
            let hash = (root || canonical.len() >= 32).then(|| keccak256(&canonical));
            let mut physical = RlpStream::new_list(if hash.is_some() || size <= 8 { 2 } else { 1 });
            physical.append(&0x20u8);
            if let Some(hash) = hash {
                physical.append(&hash.as_slice());
            } else if size <= 8 {
                physical.append(&value.as_slice());
            }
            let physical = physical.out().to_vec();
            let mut writes = Vec::new();
            let actual = encode_node(None, TrieSchema::Storage, &leaf, root, &mut writes).unwrap();
            assert_eq!(actual.hash(), hash);
            if !root {
                assert!(
                    matches!(actual.physical(),super::super::witness_rlp::Part::Raw(raw) if raw==physical)
                );
            }
            let field = hash
                .map(|h| rlp::encode(&h.as_slice()).to_vec())
                .unwrap_or_else(|| canonical.to_vec());
            let rendered = match actual.canonical() {
                super::super::witness_rlp::Part::Raw(raw) => raw.to_vec(),
                super::super::witness_rlp::Part::Data(bytes) => rlp::encode(&bytes).to_vec(),
            };
            assert_eq!(rendered, field);
            if root {
                assert_eq!(writes, vec![(keccak256(&canonical), physical)]);
                continue;
            }
            assert!(writes.is_empty());
            let extension = Node::Extension {
                part: vec![3],
                child: Box::new(leaf.clone()),
            };
            let mut parent = RlpStream::new_list(2);
            parent.append(&0x13u8).append_raw(&field, 1);
            let root = keccak256(&parent.out());
            let mut row = RlpStream::new_list(2);
            row.append(&0x13u8).append_raw(&physical, 1);
            let encoded =
                encode_node(None, TrieSchema::Storage, &extension, true, &mut writes).unwrap();
            assert_eq!(encoded.hash(), Some(root));
            assert_eq!(writes, vec![(root, row.out().to_vec())]);
        }
    }
}

#[test]
fn branch_writes_hashed_child_before_root_at_inline_boundary() {
    for size in [3, 4] {
        let mut children = empty_children();
        let mut branch = RlpStream::new_list(17);
        let mut physical = RlpStream::new_list(16);
        for (slot, len) in children.iter_mut().zip([size, 4]) {
            let value = vec![0x81; len];
            branch
                .begin_list(2)
                .append(&0x20u8)
                .append(&rlp::encode(&value.as_slice()).as_ref());
            physical.begin_list(2).append(&0x20u8).append(&value);
            *slot = Node::Leaf {
                part: LeafPath::pack(&[]),
                value: value.into_boxed_slice(),
            };
        }
        for _ in 2..16 {
            branch.append_empty_data();
            physical.append_empty_data();
        }
        let canonical = branch.append_empty_data().as_raw().to_vec();
        assert_eq!(canonical.len(), 28 + size);
        let hash = keccak256(&canonical);
        let mut parent = RlpStream::new_list(2);
        let mut row = RlpStream::new_list(2);
        parent.append(&0x13u8);
        row.append(&0x13u8);
        let mut expected = Vec::new();
        if size == 4 {
            expected.push((hash, physical.out().to_vec()));
            parent.append(&hash.as_slice());
            row.append(&hash.as_slice());
        } else {
            parent.append_raw(&canonical, 1);
            row.append_raw(&physical.out(), 1);
        }
        let root = keccak256(&parent.out());
        expected.push((root, row.out().to_vec()));
        let node = Node::Extension {
            part: vec![3],
            child: Box::new(Node::Branch(Box::new(children))),
        };
        let mut writes = vec![];
        let result = encode_node(None, TrieSchema::Storage, &node, true, &mut writes).unwrap();
        assert_eq!(result.hash(), Some(root));
        assert_eq!(writes, expected);
    }
}

#[test]
fn projected_account_keeps_short_and_hashed_fields_across_path_changes() {
    let cache = ProjectionBranches::default();
    let value = hex::decode("c9018200028200030480").unwrap();
    for (length, expected) in [(36, 31), (38, 32), (36, 31)] {
        let part = vec![7; length];
        assert_eq!(
            TrieSchema::Account
                .canonical_leaf(&encode_compact(&part, true, &mut [0; 33]), &value)
                .unwrap()
                .len(),
            expected
        );
        let leaf = Node::Leaf {
            part: LeafPath::pack(&part),
            value: value.clone().into_boxed_slice(),
        };
        for root in [false, true] {
            let encode = |cache| {
                let mut writes = Vec::new();
                let encoded =
                    encode_node(cache, TrieSchema::Account, &leaf, root, &mut writes).unwrap();
                (encoded, writes)
            };
            assert_eq!(encode(Some(&cache)), encode(None));
        }
        cache.clear();
    }
}

#[test]
fn branch_checks_reference_width_and_binds_the_original_hash_position() {
    let store = MemoryStore::default();
    let mut canonical = RlpStream::new_list(17);
    for i in 0_u8..16 {
        if i % 2 == 0 {
            canonical.append_empty_data();
        } else {
            canonical.append(&[i; 32].as_slice());
        }
    }
    canonical.append_empty_data();
    let root = keccak256(&canonical.out());
    for width in [32, 31, 33, 32] {
        let mut physical = RlpStream::new_list(16);
        for i in 0_u8..16 {
            if i % 2 == 0 {
                physical.append_empty_data();
            } else {
                physical.append(&vec![i; if i == 15 { width } else { 32 }]);
            }
        }
        store
            .nodes
            .borrow_mut()
            .insert(root, physical.out().to_vec());
        let decoded = resolve_hash(&store, "nodes", TrieSchema::Storage, root, &[]);
        if width != 32 {
            assert_eq!(
                decoded.err(),
                Some(corrupt("trie reference must be empty or 32 bytes"))
            );
            continue;
        }
        let Node::Branch(children) = decoded.unwrap() else {
            panic!("expected branch")
        };
        for (i, child) in (0_u8..).zip(children.iter()) {
            if i % 2 == 0 {
                assert!(matches!(child, Node::Empty));
            } else {
                assert!(matches!(child, Node::Hash(bytes) if *bytes == [i; 32]));
            }
        }
    }
}

#[test]
fn compact_paths_keep_both_flags_at_the_stack_limit() {
    for len in 0..=68 {
        let path: Vec<_> = (0..len).map(|i| i % 16).collect();
        for terminal in [false, true] {
            let mut buffer = [255; 33];
            let compact = encode_compact(&path, terminal, &mut buffer);
            let (flag, odd) = compact_flags(&compact).unwrap();
            assert_eq!(flag, terminal);
            assert_eq!(expand_compact(&compact, odd), path);
        }
    }
}

#[test]
fn deleting_a_divergent_key_restores_the_surviving_root() {
    for nibble in [0, 1, 2, 31, 62, 63] {
        let store = MemoryStore::default();
        let a = [0x33; 32];
        let mut b = a;
        b[nibble / 2] ^= if nibble % 2 == 0 { 0x40 } else { 4 };
        let mut trie = IncrementalTrie::new(
            &store,
            "nodes",
            TrieSchema::Storage,
            super::super::codec::empty_trie_root(),
        );
        trie.put(a, vec![1; 40]).unwrap();
        let original = trie.commit().unwrap();
        trie.put(b, vec![2; 40]).unwrap();
        let both = trie.commit().unwrap();
        assert_ne!(original.root, both.root);
        assert!(!trie.delete([0xff; 32]).unwrap());
        assert_eq!(trie.commit().unwrap().root, both.root);
        assert!(trie.delete(b).unwrap());
        let after = trie.commit().unwrap();
        assert_eq!(after.root, original.root);
        assert_eq!(after.nodes, original.nodes);
    }
}

#[test]
fn collapse_resolves_the_persisted_sibling_at_its_own_prefix() {
    let store = MemoryStore::default();
    let a = [0x33; 32];
    let mut b = a;
    b[8] ^= 1;
    let mut c = a;
    c[8] ^= 0x40;
    let mut trie = IncrementalTrie::new(
        &store,
        "nodes",
        TrieSchema::Storage,
        super::super::codec::empty_trie_root(),
    );
    for key in [a, b] {
        trie.put(key, vec![1; 32]).unwrap();
    }
    let expected = trie.commit().unwrap();
    trie.put(c, vec![2; 32]).unwrap();
    let persisted = trie.commit().unwrap();
    store.nodes.borrow_mut().extend(persisted.nodes);
    store
        .values
        .borrow_mut()
        .extend([(a, vec![1; 32]), (b, vec![1; 32]), (c, vec![2; 32])]);
    let mut reopened = IncrementalTrie::new(&store, "nodes", TrieSchema::Storage, persisted.root);
    assert!(reopened.delete(c).unwrap());
    let restored = reopened.commit().unwrap();
    assert_eq!(restored.root, expected.root);
    for (hash, row) in restored.nodes {
        assert!(expected.nodes.contains(&(hash, row)));
    }
}

#[test]
fn authenticate_branch_references_in_all_positions() {
    for count in 0..=16u8 {
        let mut physical = RlpStream::new_list(16);
        let mut canonical = RlpStream::new_list(17);
        for i in 0..16u8 {
            if i < count {
                physical.append(&[i; 32].as_slice());
                canonical.append(&[i; 32].as_slice());
            } else {
                physical.append_empty_data();
                canonical.append_empty_data();
            }
        }
        canonical.append_empty_data();
        let store = MemoryStore::default();
        let root = keccak256(&canonical.out());
        let row = physical.out().to_vec();
        store.nodes.borrow_mut().insert(root, row.clone());
        for schema in [TrieSchema::Account, TrieSchema::Storage] {
            let node = resolve_hash(&store, "nodes", schema, root, &[]).unwrap();
            let mut writes = Vec::new();
            assert_eq!(
                encode_node(None, schema, &node, true, &mut writes)
                    .unwrap()
                    .hash(),
                Some(root)
            );
            assert_eq!(writes, vec![(root, row.clone())]);
        }
        store.nodes.borrow_mut().insert([42; 32], row);
        assert!(resolve_hash(&store, "nodes", TrieSchema::Account, [42; 32], &[]).is_err());
    }
}

#[test]
fn packed_leaf_preserves_every_suffix_and_prepend_boundary() {
    let key = bytes_to_nibbles(std::array::from_fn(|i| u8::try_from(i * 7).unwrap()));
    for i in 0..=64 {
        let suffix = &key[i..];
        let path = LeafPath::pack(suffix);
        assert_eq!(
            path.compact(),
            encode_compact(suffix, true, &mut [0; 33]).as_ref()
        );
        assert_eq!(path.expand(&mut [0; 64]), suffix);
        assert_eq!(path.prepend(&key[..i]).unwrap().expand(&mut [0; 64]), key);
    }
}

#[test]
fn terminal_width_and_padding_fail_before_a_value_lookup() {
    let store = MemoryStore::default();
    for (compact, prefix, msg) in [
        (vec![0x21], vec![], "invalid compact trie key padding"),
        (vec![0x30; 33], vec![], "leaf path is not 32 bytes"),
        (vec![0x20; 33], vec![0], "leaf path is not 32 bytes"),
    ] {
        let mut stream = RlpStream::new_list(1);
        stream.append(&compact);
        let row = stream.out().to_vec();
        store.nodes.borrow_mut().insert([1; 32], row);
        assert!(
            matches!(resolve_hash(&store,"nodes",TrieSchema::Storage,[1;32],&prefix),Err(e) if e==corrupt(msg))
        );
    }
}

#[test]
fn extension_split_requires_a_remaining_key_nibble() {
    let store = MemoryStore::default();
    let mut compact = [0u8; 33];
    compact[0] = 0x10;
    let mut row = RlpStream::new_list(2);
    row.append(&compact.as_slice())
        .append(&[7u8; 32].as_slice());
    let raw = row.out().to_vec();
    let root = keccak256(&raw);
    store.nodes.borrow_mut().insert(root, raw);
    let open = || IncrementalTrie::new(&store, "nodes", TrieSchema::Storage, root);
    assert!(matches!(
        open().put([0; 32], vec![1]),
        Err(ConcreteReadError::Corrupt(reason)) if reason == "extension exceeds the fixed-width trie key"
    ));

    let mut trie = open();
    let mut key = [0; 32];
    key[31] = 1;
    trie.put(key, vec![1]).unwrap();
    assert_ne!(trie.commit().unwrap().root, root);
}

#[test]
fn deep_branch_checks_the_first_missing_version_before_an_invalid_sibling() {
    let store = MemoryStore::default();
    let mut raw = vec![0xc1, 0x20];
    for _ in 0..64 {
        let mut branch = rlp::RlpStream::new_list(16);
        branch.append_raw(&raw, 1).begin_list(0);
        for _ in 2..16 {
            branch.append_empty_data();
        }
        raw = branch.out().to_vec();
    }
    store.nodes.borrow_mut().insert([1; 32], raw);
    assert_eq!(
        resolve_hash(&store, "nodes", TrieSchema::Storage, [1; 32], &[]).err(),
        Some(corrupt("trie leaf has no selected version value"))
    );
}
