use super::*;

#[test]
fn only_exact_canonical_bytes_can_reuse_a_writer_digest() {
    let cache = ProjectionBranches::default();
    let bytes = vec![3; 532];
    let expected = keccak256(&bytes);
    assert_eq!(cache.hash_branch(bytes.clone()), expected);
    cache.clear();
    let exact = Canonical::from(bytes.clone());
    assert!(exact.matches_hash(&expected, Some(&cache), |_| panic!("expected exact reuse")));
    let mut changed = bytes.clone();
    changed[531] ^= 1;
    assert!(!Canonical::from(changed).matches_hash(&expected, Some(&cache), keccak256));
    assert!(!exact.matches_hash(&[8; 32], Some(&cache), keccak256));
    let large = Vec::with_capacity(533);
    let key = cache.hash_branch(large);
    assert!(!cache.encoded.borrow().contains_key(&key));
    for i in 0..64 {
        let bytes = vec![i; 42];
        assert_eq!(cache.hash_branch(bytes.clone()), keccak256(&bytes));
        assert!(cache.encoded.borrow().len() <= 32);
    }
    assert!(exact.matches_hash(&expected, Some(&cache), keccak256));
}

#[test]
fn writer_digest_survives_phase_change_and_requires_current_proof() {
    let (mut store, paths) = branch_with_eight_accounts();
    let cache = ProjectionBranches::default();
    let root = store.identity().state_root;
    let expected = store.inner.values[&paths[1]].clone();
    let commit = |store: &CountedStore| {
        let writer = Projected(store, &cache);
        let mut trie = IncrementalTrie::new(&writer, "2", TrieSchema::Account, root);
        trie.put(paths[1], expected.clone())?;
        trie.commit()
    };
    assert_eq!(commit(&store).unwrap().root, root);
    cache.clear();
    assert_eq!(
        cache.verify(&store, paths[1]),
        Ok(PathProof::Member(expected.clone()))
    );
    assert_eq!(cache.digest_hits.get(), 1);
    assert_eq!(commit(&store).unwrap().root, root);
    assert_eq!(cache.digest_hits.get(), 2);
    let sibling = store.inner.values.remove(&paths[7]).unwrap();
    assert_eq!(
        cache.verify(&store, paths[1]),
        Err(ConcreteReadError::HistoryUnavailable(store.identity()))
    );
    assert_eq!(
        commit(&store).err(),
        Some(corrupt("trie leaf has no selected version value"))
    );
    store.inner.values.insert(paths[7], expected.clone());
    assert_eq!(
        cache.verify(&store, paths[1]),
        Err(corrupt("physical leaf hash hint does not match its value"))
    );
    assert_eq!(
        commit(&store).err(),
        Some(corrupt("physical leaf hash hint differs from its value"))
    );
    store.inner.values.insert(paths[7], sibling);
    let (other, _) = branch_with_reference([0xcd; 32]);
    store.inner.nodes.insert(
        root,
        other.inner.nodes[&other.identity().state_root].clone(),
    );
    assert_eq!(
        cache.verify(&store, paths[1]),
        Err(corrupt("physical trie root hash mismatch"))
    );
    assert_eq!(
        commit(&store).err(),
        Some(corrupt(
            "loaded trie node bytes do not match their hash key"
        ))
    );
    assert_eq!(cache.digest_hits.get(), 2);
}

#[test]
fn storage_branches_do_not_use_the_account_digest_table() {
    let (mut store, paths) = branch_with_eight_accounts();
    let cache = ProjectionBranches::default();
    let empty = super::super::super::codec::empty_trie_root();
    let root = {
        let writer = Projected(&store, &cache);
        let mut trie = IncrementalTrie::new(&writer, "4", TrieSchema::Storage, empty);
        for path in &paths[..2] {
            trie.put(*path, store.inner.values[path].clone()).unwrap();
        }
        trie.commit().unwrap()
    };
    assert!(cache.encoded.borrow().is_empty());
    store.inner.nodes.extend(root.nodes);
    let physical = Rlp::new(&store.inner.nodes[&root.root]);
    let mut canonical = RlpStream::new_list(17);
    for i in 0..2 {
        let hint = physical.at(i).unwrap().at(1).unwrap().data().unwrap();
        assert_eq!(hint.len(), 32);
        canonical.append(&hint);
    }
    for _ in 2..17 {
        canonical.append_empty_data();
    }
    assert_eq!(cache.hash_branch(canonical.out().to_vec()), root.root);
    assert!(cache.encoded.borrow().contains_key(&root.root));
    let writer = Projected(&store, &cache);
    let mut trie = IncrementalTrie::new(&writer, "4", TrieSchema::Storage, root.root);
    trie.put(paths[1], vec![9]).unwrap();
    assert_eq!(cache.digest_hits.get(), 0);
}

#[test]
fn compact_leaf_reconstructs_each_prefix_width() {
    let key = std::array::from_fn(|i| u8::try_from(i * 7 + 13).unwrap());
    let path = bytes_to_nibbles(key);
    for width in 0_usize..=64 {
        let mut compact = vec![if width % 2 == 0 {
            0x20
        } else {
            0x30 | path[width]
        }];
        compact.extend_from_slice(&key[width.div_ceil(2)..]);
        assert_eq!(compact_shape(&compact), Ok((true, 64 - width)));
        assert_eq!(leaf_key(&path[..width], &compact), Ok(key));
    }
    for bad in [&[][..], &[0x21], &[0x40], &[0x30; 33]] {
        assert!(compact_shape(bad).is_err());
    }
    assert_eq!(
        leaf_key(&[16], &[0x30; 32]),
        Err(corrupt("physical trie key has invalid nibbles"))
    );
}

#[test]
fn projected_hash_branch_rechecks_the_selected_child_and_current_siblings() {
    let (mut store, paths) = branch_with_eight_accounts();
    let mut compact = [0; 32];
    compact[0] = 0x30;
    let mut leaf = RlpStream::new_list(1);
    leaf.append(&compact.as_slice());
    let hash = keccak256(
        &TrieSchema::Account
            .canonical_leaf(&compact, &store.inner.values[&paths[0]])
            .unwrap(),
    );
    let mut physical = RlpStream::new_list(16);
    let mut canonical = RlpStream::new_list(17);
    for stream in [&mut physical, &mut canonical] {
        stream.append(&hash.as_slice()).append(&[4; 32].as_slice());
        for _ in 2..16 {
            stream.append_empty_data();
        }
    }
    canonical.append_empty_data();
    let root = keccak256(&canonical.out());
    store.inner.identity.state_root = root;
    store.inner.nodes =
        BTreeMap::from([(root, physical.out().to_vec()), (hash, leaf.out().to_vec())]);
    let cache = ProjectionBranches::default();
    let check = |s: &CountedStore, path| {
        let plain = verify_path(s, root, path, "2", "3", |p| p, TrieSchema::Account);
        let projected = cache.verify(s, path);
        assert_eq!(plain, projected);
        projected
    };
    for _ in 0..2 {
        assert_eq!(
            check(&store, paths[0]).unwrap(),
            PathProof::Member(store.inner.values[&paths[0]].clone())
        );
        assert_eq!(check(&store, paths[2]).unwrap(), PathProof::NonMember);
    }
    assert!(cache.hits() > 0);
    let row = store.inner.nodes.remove(&hash).unwrap();
    assert!(matches!(
        check(&store, paths[0]),
        Err(ConcreteReadError::HistoryUnavailable(_))
    ));
    store.inner.nodes.insert(hash, row);
    let branch = store.inner.nodes.get_mut(&root).unwrap();
    let sibling = branch.iter_mut().rfind(|b| **b == 4).unwrap();
    *sibling ^= 1;
    assert!(check(&store, paths[0]).is_err());
}

#[test]
fn verified_bytes_require_both_digest_and_full_current_input() {
    let cache = ProjectionBranches::default();
    let bytes = vec![7; 532];
    let expected = keccak256(&bytes);
    let exact = Canonical::from(bytes.clone());
    assert!(exact.matches_hash(&expected, Some(&cache), keccak256));
    cache.clear();
    assert!(exact.matches_hash(&expected, Some(&cache), |_| panic!("expected reuse")));
    let mut changed = bytes.clone();
    changed[531] ^= 1;
    assert!(!Canonical::from(changed).matches_hash(&expected, Some(&cache), keccak256));
    let mut other = expected;
    other[31] ^= 1;
    assert!(!exact.matches_hash(&other, Some(&cache), keccak256));
    assert!(exact.matches_hash(&expected, Some(&cache), |_| panic!(
        "failed checks must not replace a valid entry"
    )));
    for i in 0_u16..300 {
        let raw = i.to_be_bytes().to_vec();
        let hash = keccak256(&raw);
        assert!(Canonical::from(raw).matches_hash(&hash, Some(&cache), keccak256));
    }
    assert_eq!(cache.verified.borrow().len(), 128);
    assert!(exact.matches_hash(&expected, Some(&cache), keccak256));
}

#[test]
fn colliding_reconstructions_evict_and_oversized_inputs_bypass() {
    let cache = ProjectionBranches::default();
    let first = vec![1; 32];
    let digest = keccak256(&first);
    let second = (0_u16..=u16::MAX)
        .map(|n| n.to_be_bytes().to_vec())
        .find(|row| keccak256(row)[0] & 127 == digest[0] & 127)
        .unwrap();
    let other = keccak256(&second);
    let original = Canonical::from(first);
    assert!(original.matches_hash(&digest, Some(&cache), keccak256));
    assert!(Canonical::from(second).matches_hash(&other, Some(&cache), keccak256));
    let mut called = false;
    assert!(original.matches_hash(&digest, Some(&cache), |bytes| {
        called = true;
        keccak256(bytes)
    }));
    assert!(called);
    let big = vec![4; 533];
    let key = keccak256(&big);
    let large = Canonical::from(big);
    for _ in 0..2 {
        called = false;
        assert!(large.matches_hash(&key, Some(&cache), |bytes| {
            called = true;
            keccak256(bytes)
        }));
        assert!(called);
    }
}
