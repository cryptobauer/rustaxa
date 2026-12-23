use std::collections::BTreeMap;

use rustaxa_types::concrete_state::ConcreteStateIdentity;

mod go_fixture;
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

    branches.clear();
    assert_eq!(branches.leaves.borrow().len(), paths.len());
    assert_eq!(
        branches.verify(&store, paths[0]),
        uncached(&store, paths[0])
    );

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

#[test]
fn projection_limits_leaf_storage_and_recomputes_evicted_encodings() {
    let cache = ProjectionBranches::default();
    let value = hex::decode("c9018200028200030480").unwrap();
    for i in (0..513_u16).chain([0]) {
        let mut compact = [0x20, 0, 0];
        compact[1..].copy_from_slice(&i.to_be_bytes());
        let canonical = TrieSchema::Account
            .canonical_leaf(&compact, &value)
            .unwrap();
        let hash = keccak256(&canonical);
        assert_eq!(
            cache.account_leaf(&compact, &value).unwrap(),
            ((canonical.len() < 32).then_some(canonical), hash)
        );
        assert!(cache.leaves.borrow().len() <= 512);
    }
}

use super::super::trie_writer::{IncrementalTrie, TrieWriteStore};
struct Projected<'a>(&'a CountedStore, &'a ProjectionBranches);
impl TrieWriteStore for Projected<'_> {
    fn projection(&self) -> Option<&ProjectionBranches> {
        Some(self.1)
    }
    fn node<'a>(
        &'a self,
        column: &str,
        hash: &'a [u8; 32],
    ) -> Result<Option<std::borrow::Cow<'a, [u8]>>, ConcreteReadError> {
        self.0.node_bytes(column, hash)
    }
    fn value(&self, key: [u8; 32]) -> Result<Option<Vec<u8>>, ConcreteReadError> {
        Ok(self.0.inner.values.get(&key).cloned())
    }
}

#[test]
fn projection_preserves_inline_and_hashed_children_with_physical_hints() {
    let (mut store, paths) = branch_with_eight_accounts();
    let path = paths[0];
    let value = hex::decode("c9018200028200030480").unwrap();
    store.inner.values.insert(path, value.clone());
    let cache = ProjectionBranches::default();
    for (length, expected) in [(19, 31), (20, 32), (19, 31)] {
        let mut compact = vec![0; length];
        compact[0] = 0x20;
        let extension = vec![0; 34 - length];
        let mut child = RlpStream::new_list(2);
        child
            .append(&compact)
            .append(&physical_account_commitment_rlp(&value).unwrap());
        let bytes = child.out();
        assert_eq!(bytes.len(), expected);
        let digest = keccak256(&bytes);
        let mut parent = RlpStream::new_list(2);
        parent.append(&extension);
        if expected < 32 {
            parent.append_raw(&bytes, 1);
        } else {
            parent.append(&digest.as_slice());
        }
        let root = keccak256(&parent.out());
        store.inner.identity.state_root = root;
        for valid in [true, true, false] {
            let mut physical = RlpStream::new_list(2);
            let mut hint = digest;
            if !valid {
                hint[0] ^= 1;
            }
            physical
                .append(&extension)
                .begin_list(2)
                .append(&compact)
                .append(&hint.as_slice());
            store.inner.nodes.insert(root, physical.out().to_vec());
            let expected = if valid {
                Ok(PathProof::Member(value.clone()))
            } else {
                Err(corrupt("physical leaf hash hint does not match its value"))
            };
            assert_eq!(cache.verify(&store, path), expected);
            assert_eq!(
                verify_path(
                    &store,
                    root,
                    path,
                    "2",
                    "3",
                    |path| path,
                    TrieSchema::Account
                ),
                expected
            );
            let writer = Projected(&store, &cache);
            let mut trie = IncrementalTrie::new(&writer, "2", TrieSchema::Account, root);
            assert_eq!(
                trie.put(path, value.clone()),
                if valid {
                    Ok(())
                } else {
                    Err(corrupt("physical leaf hash hint differs from its value"))
                }
            );
            cache.clear();
        }
    }
}

#[test]
fn skipped_siblings_keep_depth_and_reference_error_order() {
    let (store, _) = branch_with_eight_accounts();
    let context = Context {
        store: &store,
        target: [1; 64],
        node_column: "2",
        value_column: "3",
        value_prefix: |path| path,
        schema: TrieSchema::Account,
        account_cache: None,
        projection_branches: None,
    };
    for length in [0, 32] {
        let mut branch = RlpStream::new_list(16);
        for _ in 0..16 {
            branch.append(&vec![5_u8; length]);
        }
        let raw = branch.out();
        assert!(context.node(&raw, &[], false, 127).is_ok());
        assert_eq!(
            context.node(&raw, &[], false, 128).err(),
            Some(corrupt("physical trie path exceeds its depth bound"))
        );
        let mut branch = RlpStream::new_list(16);
        branch.append(&vec![5_u8; length]);
        for _ in 1..16 {
            branch.append(&[6_u8; 31].as_slice());
        }
        let raw = branch.out();
        assert_eq!(
            context.node(&raw, &[], false, 127).err(),
            Some(corrupt("physical trie reference must be empty or 32 bytes"))
        );
    }
}

mod reference;

#[test]
fn projected_paths_match_full_addresses_across_phase_changes() {
    let branches = ProjectionBranches::default();
    for i in [0, 1, 0, 2, 3, 4, 1, 0, 5, 1] {
        let mut address = [0; 20];
        address[13] = i;
        let expected = crate::concrete_state::codec::account_version_prefix(address);
        assert_eq!(branches.account_path(address), expected);
        branches.clear();
        assert_eq!(branches.account_path(address), expected);
    }
}

#[test]
fn writer_rechecks_warm_sibling_values() {
    let (mut store, paths) = branch_with_eight_accounts();
    let cache = ProjectionBranches::default();
    cache.verify(&store, paths[0]).unwrap();
    let value = store.inner.values[&paths[0]].clone();
    for row in [Some(value.clone()), Some(vec![0xff]), Some(vec![]), None] {
        store.inner.values.remove(&paths[7]);
        if let Some(bytes) = row {
            store.inner.values.insert(paths[7], bytes);
        }
        let error = |cache| {
            let writer = Projected(&store, cache);
            let mut trie = IncrementalTrie::new(
                &writer,
                "2",
                TrieSchema::Account,
                store.identity().state_root,
            );
            trie.put(paths[0], value.clone()).unwrap_err()
        };
        assert_eq!(error(&cache), error(&ProjectionBranches::default()));
    }
}
