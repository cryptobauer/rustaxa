use std::collections::BTreeMap;

use rustaxa_types::concrete_state::ConcreteStateIdentity;

use super::*;

#[derive(Clone)]
struct MemoryStore {
    identity: ConcreteStateIdentity,
    nodes: BTreeMap<[u8; 32], Vec<u8>>,
    values: BTreeMap<[u8; 32], Vec<u8>>,
}

impl PhysicalTrieStore for MemoryStore {
    fn identity(&self) -> ConcreteStateIdentity {
        self.identity
    }

    fn node(&self, _column: &str, hash: [u8; 32]) -> Result<Option<Vec<u8>>, ConcreteReadError> {
        Ok(self.nodes.get(&hash).cloned())
    }

    fn value(
        &self,
        _column: &str,
        prefix: [u8; 32],
        _period: FinalChainBlockNumber,
    ) -> Result<Option<SelectedVersion>, ConcreteReadError> {
        Ok(self
            .values
            .get(&prefix)
            .cloned()
            .map(|value| SelectedVersion { value }))
    }
}

struct CountedStore {
    inner: MemoryStore,
    nodes: std::cell::Cell<usize>,
    values: std::cell::Cell<usize>,
}

impl PhysicalTrieStore for CountedStore {
    fn identity(&self) -> ConcreteStateIdentity {
        self.inner.identity()
    }

    fn node(&self, column: &str, hash: [u8; 32]) -> Result<Option<Vec<u8>>, ConcreteReadError> {
        self.nodes.set(self.nodes.get() + 1);
        self.inner.node(column, hash)
    }

    fn value(
        &self,
        column: &str,
        prefix: [u8; 32],
        period: FinalChainBlockNumber,
    ) -> Result<Option<SelectedVersion>, ConcreteReadError> {
        self.values.set(self.values.get() + 1);
        self.inner.value(column, prefix, period)
    }
}

fn branch_with_eight_accounts() -> (CountedStore, [[u8; 32]; 8]) {
    branch_with_reference([0xab; 32])
}

fn branch_with_reference(hash: [u8; 32]) -> (CountedStore, [[u8; 32]; 8]) {
    let paths = std::array::from_fn(|index| {
        let mut path = [0; 32];
        path[0] = u8::try_from(index).unwrap() << 4;
        path
    });
    let mut physical_branch = RlpStream::new_list(16);
    let mut canonical_branch = RlpStream::new_list(17);
    let mut values = BTreeMap::new();
    let mut compact = [0; 32];
    compact[0] = 0x30;
    for (nonce, path) in (1_u64..).zip(paths) {
        let mut physical_account = RlpStream::new_list(5);
        physical_account
            .append(&nonce)
            .append(&100_u64)
            .append_empty_data()
            .append_empty_data()
            .append(&0_u64);
        let mut committed_account = RlpStream::new_list(4);
        committed_account
            .append(&nonce)
            .append(&100_u64)
            .append(&super::super::codec::empty_trie_root().as_slice())
            .append(&super::super::codec::empty_code_hash().as_slice());
        let committed_account = committed_account.out();
        let mut canonical_leaf = RlpStream::new_list(2);
        canonical_leaf
            .append(&compact.as_slice())
            .append(&committed_account.as_ref());
        let leaf_hash = keccak256(&canonical_leaf.out());
        let mut physical_leaf = RlpStream::new_list(2);
        physical_leaf
            .append(&compact.as_slice())
            .append(&leaf_hash.as_slice());
        let physical_leaf = physical_leaf.out();
        physical_branch.append_raw(&physical_leaf, 1);
        canonical_branch.append(&leaf_hash.as_slice());
        values.insert(path, physical_account.out().to_vec());
    }
    physical_branch.append(&hash.as_slice());
    canonical_branch.append(&hash.as_slice());
    for _ in 9..16 {
        physical_branch.append_empty_data();
        canonical_branch.append_empty_data();
    }
    canonical_branch.append_empty_data();
    let root = keccak256(&canonical_branch.out());
    let store = CountedStore {
        inner: MemoryStore {
            identity: ConcreteStateIdentity {
                period: FinalChainBlockNumber::GENESIS,
                state_root: root,
            },
            nodes: BTreeMap::from([(root, physical_branch.out().to_vec())]),
            values,
        },
        nodes: 0.into(),
        values: 0.into(),
    };
    (store, paths)
}

#[test]
fn shares_sibling_account_reads_and_preserves_lazy_proof_errors() {
    let (mut store, paths) = branch_with_eight_accounts();
    let cache = AccountProofCache::default();
    let uncached = |store: &CountedStore, path| {
        verify_path(
            store,
            store.identity().state_root,
            path,
            "2",
            "3",
            |path| path,
            TrieSchema::Account,
        )
    };
    for path in paths {
        assert_eq!(
            uncached(&store, path).unwrap(),
            PathProof::Member(store.inner.values[&path].clone())
        );
    }
    assert_eq!((store.nodes.replace(0), store.values.replace(0)), (8, 64));

    for path in paths {
        assert_eq!(
            verify_account_path(&store, path, &cache).unwrap(),
            PathProof::Member(store.inner.values[&path].clone())
        );
    }
    assert_eq!((store.nodes.get(), store.values.get()), (1, 8));

    let mut absent = [0; 32];
    absent[0] = 0x90;
    assert_eq!(
        verify_account_path(&store, absent, &cache).unwrap(),
        PathProof::NonMember
    );
    assert_eq!(store.values.get(), 8);

    let mut missing = [0; 32];
    missing[0] = 0x80;
    let before = store.nodes.get();
    let error = Err(ConcreteReadError::HistoryUnavailable(store.identity()));
    assert_eq!(verify_account_path(&store, missing, &cache), error);
    assert_eq!(store.nodes.get(), before + 1);
    assert_eq!(uncached(&store, missing), error);

    for raw in [vec![0xc0], vec![0x80]] {
        store.inner.nodes.insert([0xab; 32], raw);
        verify_account_path(&store, paths[0], &cache).unwrap();
        let error = uncached(&store, missing);
        assert!(matches!(error, Err(ConcreteReadError::Corrupt(_))));
        let before = store.nodes.get();
        assert_eq!(verify_account_path(&store, missing, &cache), error);
        assert_eq!(store.nodes.get(), before + 1);
    }
}

#[test]
fn verifies_membership_and_absence_below_a_proved_hash_reference() {
    let (fixture, _) = branch_with_eight_accounts();
    let root = &fixture.inner.nodes[&fixture.identity().state_root];
    let leaf = Rlp::new(root).at(0).unwrap();
    let hash = leaf.at(1).unwrap().data().unwrap().try_into().unwrap();
    let (mut store, paths) = branch_with_reference(hash);
    let mut member = [0_u8; 32];
    member[0] = 0x80;
    let value = store.inner.values[&paths[0]].clone();
    store.inner.nodes.insert(hash, leaf.as_raw().to_vec());
    store.inner.values.insert(member, value.clone());
    let cache = AccountProofCache::default();

    verify_account_path(&store, paths[0], &cache).unwrap();
    assert_eq!((store.nodes.get(), store.values.get()), (1, 8));
    assert_eq!(
        verify_account_path(&store, member, &cache).unwrap(),
        PathProof::Member(value)
    );
    assert_eq!((store.nodes.get(), store.values.get()), (2, 9));

    let mut absent = member;
    absent[31] = 1;
    assert_eq!(
        verify_account_path(&store, absent, &cache).unwrap(),
        PathProof::NonMember
    );
    assert_eq!((store.nodes.get(), store.values.get()), (3, 9));
}

#[test]
fn failed_root_does_not_retain_members_or_hash_references() {
    let (mut store, paths) = branch_with_eight_accounts();
    let root = store.inner.identity.state_root;
    let incorrect_root = [0xff; 32];
    let raw = store.inner.nodes.remove(&root).unwrap();
    store.inner.nodes.insert(incorrect_root, raw);
    store.inner.identity.state_root = incorrect_root;
    let cache = AccountProofCache::default();

    for path in paths[..2].iter().copied() {
        assert_eq!(
            verify_account_path(&store, path, &cache),
            Err(corrupt("physical trie root hash mismatch"))
        );
    }
    assert_eq!((store.nodes.get(), store.values.get()), (2, 16));
    let mut missing_child = [0_u8; 32];
    missing_child[0] = 0x80;
    assert_eq!(
        verify_account_path(&store, missing_child, &cache),
        Err(ConcreteReadError::HistoryUnavailable(store.identity()))
    );
    assert_eq!(store.nodes.get(), 4);
    assert!(cache.member(paths[0]).is_none());
    assert!(
        cache
            .hash_reference(&bytes_to_nibbles(missing_child))
            .is_none()
    );
}

#[test]
fn verifies_pinned_go_branch_extension_and_nonmembership_fixture() {
    // public.json node_history[2], emitted by both pinned Go references.
    let root = decode_hex_32("acde2a8675590a1f104ae5db7c4ab5ef0be55ebdd63b6b63f0aa5474fd5620dc");
    let mut store = MemoryStore {
        identity: ConcreteStateIdentity {
            period: FinalChainBlockNumber::new(1),
            state_root: root,
        },
        nodes: BTreeMap::new(),
        values: BTreeMap::new(),
    };
    for (hash, node) in [
        (
            "11eec08482c5316b7562422fade7059df9794c5b5fc0eddfe52d985f6d00b146",
            "f843a1200100000000000000000000000000000000000000000000000000000000000001a011eec08482c5316b7562422fade7059df9794c5b5fc0eddfe52d985f6d00b146",
        ),
        (
            "1b174252b29aa58b9c5446f818d6a89f1987b3502d5ec8fc0bb0807433eaaf15",
            "f89680f842a02000000000000000000000000000000000000000000000000000000000000001a0f9aa104e4c11dab9f96b33feb13e7ef0d37e8bcf2d6920172bc6d1c60392167bf842a02000000000000000000000000000000000000000000000000000000000000002a0a9d2c714abcf26a6371624afc6baf84e67dd9287f8f1408b07b99a30d5ed2b6e80808080808080808080808080",
        ),
        (
            "5469ad332e5de42c6030829cfaad5080425441be8066edfaaf63d6bf90d06150",
            "e210a01b174252b29aa58b9c5446f818d6a89f1987b3502d5ec8fc0bb0807433eaaf15",
        ),
        (
            "acde2a8675590a1f104ae5db7c4ab5ef0be55ebdd63b6b63f0aa5474fd5620dc",
            "f873a01b174252b29aa58b9c5446f818d6a89f1987b3502d5ec8fc0bb0807433eaaf158080808080808080808080808080f842a031000000000000000000000000000000000000000000000000000000000000f1a0593d9d0f1d5cc62870cc75287b06bc5c1cb3b78cc91bd783234ee39d9f6ede14",
        ),
    ] {
        store.nodes.insert(decode_hex_32(hash), decode_hex(node));
    }
    for (key, value) in [
        (
            "0100000000000000000000000000000000000000000000000000000000000001",
            "01",
        ),
        (
            "0200000000000000000000000000000000000000000000000000000000000002",
            "0000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000",
        ),
        (
            "f1000000000000000000000000000000000000000000000000000000000000f1",
            "03",
        ),
    ] {
        store.values.insert(decode_hex_32(key), decode_hex(value));
    }

    for key in store.values.keys().copied() {
        assert!(matches!(
            verify_path(
                &store,
                root,
                key,
                "nodes",
                "values",
                |path| path,
                TrieSchema::Storage
            ),
            Ok(PathProof::Member(_))
        ));
    }
    let missing = decode_hex_32("0300000000000000000000000000000000000000000000000000000000000003");
    assert_eq!(
        verify_path(
            &store,
            root,
            missing,
            "nodes",
            "values",
            |path| path,
            TrieSchema::Storage,
        )
        .unwrap(),
        PathProof::NonMember
    );

    let expected_entries = store
        .values
        .iter()
        .map(|(key, value)| (*key, value.clone()))
        .collect::<Vec<_>>();
    let expected_value_bytes = expected_entries
        .iter()
        .map(|(_, value)| value.len() as u64)
        .sum();
    let inventory = inventory_storage_trie(
        &store,
        root,
        |path| path,
        InventoryLimits {
            max_nodes: 32,
            max_leaves: 3,
            max_value_bytes: expected_value_bytes,
        },
    )
    .unwrap();
    let retained = inventory_touched_storage_trie(
        &store,
        root,
        |path| path,
        InventoryLimits {
            max_nodes: 32,
            max_leaves: 3,
            max_value_bytes: expected_value_bytes,
        },
    )
    .unwrap();
    assert_eq!(retained.entries, inventory.entries);
    assert_eq!(retained.nodes_visited, inventory.nodes_visited);
    assert_eq!(retained.value_bytes, inventory.value_bytes);
    assert_eq!(
        retained.hashed_nodes,
        std::collections::BTreeSet::from([
            root,
            decode_hex_32("1b174252b29aa58b9c5446f818d6a89f1987b3502d5ec8fc0bb0807433eaaf15"),
        ])
    );
    assert_eq!(inventory.entries, expected_entries);
    assert_eq!(inventory.value_bytes, expected_value_bytes);
    assert!(inventory.nodes_visited > inventory.entries.len() as u64);
    assert_eq!(
        inventory_storage_trie(
            &store,
            root,
            |path| path,
            InventoryLimits {
                max_nodes: 0,
                max_leaves: 3,
                max_value_bytes: expected_value_bytes,
            },
        ),
        Err(InventoryError::LimitExceeded {
            resource: InventoryResource::Nodes,
            limit: 0,
            required: 1,
        })
    );
    assert!(matches!(
        inventory_storage_trie(
            &store,
            root,
            |path| path,
            InventoryLimits {
                max_nodes: 32,
                max_leaves: 2,
                max_value_bytes: expected_value_bytes,
            },
        ),
        Err(InventoryError::LimitExceeded {
            resource: InventoryResource::Leaves,
            limit: 2,
            required: 3,
        })
    ));
    assert!(matches!(
        inventory_storage_trie(
            &store,
            root,
            |path| path,
            InventoryLimits {
                max_nodes: 32,
                max_leaves: 3,
                max_value_bytes: expected_value_bytes - 1,
            },
        ),
        Err(InventoryError::LimitExceeded {
            resource: InventoryResource::ValueBytes,
            limit,
            required,
        }) if limit == expected_value_bytes - 1 && required > limit
    ));

    let mut incomplete = store.clone();
    incomplete.nodes.remove(&decode_hex_32(
        "1b174252b29aa58b9c5446f818d6a89f1987b3502d5ec8fc0bb0807433eaaf15",
    ));
    assert_eq!(
        verify_path(
            &incomplete,
            root,
            decode_hex_32("0100000000000000000000000000000000000000000000000000000000000001"),
            "nodes",
            "values",
            |path| path,
            TrieSchema::Storage,
        ),
        Err(ConcreteReadError::HistoryUnavailable(store.identity))
    );
    assert_eq!(
        inventory_storage_trie(
            &incomplete,
            root,
            |path| path,
            InventoryLimits {
                max_nodes: 32,
                max_leaves: 3,
                max_value_bytes: expected_value_bytes,
            },
        ),
        Err(InventoryError::Read(ConcreteReadError::HistoryUnavailable(
            store.identity
        )))
    );
}

fn decode_hex(input: &str) -> Vec<u8> {
    assert_eq!(input.len() % 2, 0);
    (0..input.len())
        .step_by(2)
        .map(|index| {
            let digit = |value: u8| match value {
                b'0'..=b'9' => value - b'0',
                b'a'..=b'f' => value - b'a' + 10,
                _ => panic!("invalid fixture hex"),
            };
            digit(input.as_bytes()[index]) << 4 | digit(input.as_bytes()[index + 1])
        })
        .collect()
}

fn decode_hex_32(input: &str) -> [u8; 32] {
    decode_hex(input).try_into().unwrap()
}

#[test]
fn projection_reuses_checked_leaf_digest_without_hiding_errors() {
    let (mut store, paths) = branch_with_eight_accounts();
    let address_path = paths[0];
    let value = store.inner.values[&address_path].clone();
    let mut compact = vec![0x20];
    compact.extend_from_slice(&address_path);
    let commitment = physical_account_commitment_rlp(&value).unwrap();
    let mut canonical = RlpStream::new_list(2);
    canonical.append(&compact).append(&commitment);
    let digest = keccak256(&canonical.out());
    let physical = |hint: [u8; 32]| {
        let mut node = RlpStream::new_list(2);
        node.append(&compact).append(&hint.as_slice());
        node.out().to_vec()
    };
    store.inner.identity.state_root = digest;
    store.inner.nodes.insert(digest, physical(digest));
    let branches = ProjectionBranches::default();
    assert_eq!(
        branches.verify(&store, address_path),
        Ok(PathProof::Member(value))
    );
    assert_eq!(branches.leaf_hits(), 1);
    assert_eq!((store.nodes.get(), store.values.get()), (1, 1));

    store.inner.nodes.insert(digest, physical([0xaa; 32]));
    assert_eq!(
        branches.verify(&store, address_path),
        Err(corrupt("physical leaf hash hint does not match its value"))
    );
    store.inner.nodes.insert(digest, physical(digest));
    let missing = store.inner.values.remove(&address_path).unwrap();
    assert_eq!(
        branches.verify(&store, address_path),
        Err(ConcreteReadError::HistoryUnavailable(store.identity()))
    );
    store.inner.values.insert(address_path, missing);
    store.inner.identity.state_root = [0xff; 32];
    store.inner.nodes.insert([0xff; 32], physical(digest));
    assert_eq!(
        branches.verify(&store, address_path),
        Err(corrupt("physical trie root hash mismatch"))
    );
}

#[test]
fn projection_reuses_embedded_leaf_digests_in_scalar_error_order() {
    let uncached = |store: &CountedStore, path| {
        verify_path(
            store,
            store.identity().state_root,
            path,
            "2",
            "3",
            |path| path,
            TrieSchema::Account,
        )
    };
    let (mut store, paths) = branch_with_eight_accounts();
    let branches = ProjectionBranches::default();
    for target in [paths[0], paths[7]] {
        assert_eq!(branches.verify(&store, target), uncached(&store, target));
    }
    assert_eq!(branches.hits(), 0);
    assert_eq!(branches.leaf_hits(), 16);
    assert_eq!(branches.leaves.borrow().len(), paths.len());

    // Keep the original physical hint and change only the version row.
    let original = store.inner.values[&paths[1]].clone();
    let different = store.inner.values[&paths[2]].clone();
    assert_ne!(original, different);
    store.inner.values.insert(paths[1], different);
    let expected = Err(corrupt("physical leaf hash hint does not match its value"));
    for target in [paths[0], paths[7]] {
        assert_eq!(uncached(&store, target), expected);
        assert_eq!(branches.verify(&store, target), expected);
    }
    store.inner.values.insert(paths[1], original);
    store.inner.values.remove(&paths[1]);
    store.inner.values.insert(paths[6], Vec::new());
    for target in [paths[0], paths[7]] {
        let before = store.values.get();
        let expected = uncached(&store, target);
        let reads = store.values.get() - before;
        assert_eq!(
            expected,
            Err(ConcreteReadError::HistoryUnavailable(store.identity()))
        );
        let before = store.values.get();
        assert_eq!(branches.verify(&store, target), expected);
        assert_eq!(store.values.get() - before, reads);
    }
}

#[test]
fn projection_reads_current_physical_row_when_commitment_is_unchanged() {
    let (mut store, paths) = branch_with_eight_accounts();
    let path = paths[1];
    let branches = ProjectionBranches::default();
    assert!(matches!(
        branches.verify(&store, path),
        Ok(PathProof::Member(_))
    ));

    let old = store.inner.values[&path].clone();
    let record = Rlp::new(&old);
    let mut replacement = RlpStream::new_list(5);
    replacement
        .append(&record.val_at::<u64>(0).unwrap())
        .append(&record.val_at::<u64>(1).unwrap())
        .append(&super::super::codec::empty_trie_root().as_slice())
        .append_empty_data()
        .append(&0_u64);
    let replacement = replacement.out().to_vec();
    assert_ne!(old, replacement);
    assert_eq!(
        physical_account_commitment_rlp(&old).unwrap(),
        physical_account_commitment_rlp(&replacement).unwrap()
    );

    store.inner.values.insert(path, replacement.clone());
    let expected = Ok(PathProof::Member(replacement));
    assert_eq!(branches.verify(&store, path), expected);
    assert_eq!(
        verify_path(
            &store,
            store.identity().state_root,
            path,
            "2",
            "3",
            |path| path,
            TrieSchema::Account,
        ),
        expected
    );
}
