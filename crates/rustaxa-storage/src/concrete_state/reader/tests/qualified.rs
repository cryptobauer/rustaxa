use super::*;

#[test]
fn key_codecs_match_qualified_mainnet_fixture() {
    let mut address = [0_u8; 20];
    address[19] = 0xfe;
    assert_eq!(
        format!(
            "{:x}",
            ethereum_types::H256(account_version_prefix(address))
        ),
        "d24e8fff20c5317074c54fd54ca9f1fc8fef36bb70c44b55f90a70c621b91f9a"
    );
    let logical_key = ConcreteStorageKey(keccak256(&[7]));
    assert_eq!(
        format!(
            "{:x}",
            ethereum_types::H256(storage_version_prefix(address, logical_key))
        ),
        "eb3d31d3bc4e19e9f34879af5649be903e5b2b1136e2df2dd349c560a7704b1b"
    );
}

#[test]
fn account_commitment_preserves_physical_integers_and_normalizes_only_empty_hashes() {
    let physical = physical_account(&[], &[], None, None, 9);
    let record = decode_physical_account(&physical).unwrap();
    assert_eq!(
        account_commitment_rlp(&record).unwrap(),
        decode_hex(
            "f8448080a056e81f171bcc55a6ff8345e692c0f86e5b48e01b996cadc001622fb5e363b421a0c5d2460186f7233c927e7db2dcc703c0e500b653ca82273b7bfad8045d85a470"
        )
    );

    let short_hashes = decode_physical_account(&decode_hex("c701820002030480")).unwrap();
    assert_eq!(short_hashes.account.storage_root.unwrap()[31], 3);
    assert_eq!(short_hashes.account.code_hash.unwrap()[31], 4);
    assert_eq!(
        short_hashes.account.nonce,
        rustaxa_types::FinalChainNonce::from_u64(1)
    );
    assert_eq!(short_hashes.account.balance.value().to_bytes_be(), [2]);

    let legacy = physical_account(&[1], &[0, 2], Some([3; 32]), Some([4; 32]), 0);
    let record = decode_physical_account(&legacy).unwrap();
    let commitment = account_commitment_rlp(&record).unwrap();
    assert_eq!(
        rlp::Rlp::new(&commitment).at(1).unwrap().data().unwrap(),
        [0, 2]
    );
}

#[test]
#[ignore = "requires the independently copied qualified mainnet snapshot"]
fn qualified_snapshot_fixture_has_verified_paths_and_bytes() {
    let path = std::env::var_os("RUSTAXA_QUALIFIED_STATE_DB")
        .expect("RUSTAXA_QUALIFIED_STATE_DB must name the copied state_db");
    let identity = ConcreteStateIdentity {
        period: FinalChainBlockNumber::new(25_706_949),
        state_root: decode_hex_32(
            "b12e770de99e3ca011ea30d63b1321d4d7a7ca7dfa4ba189fc4e8ca4c73d0227",
        ),
    };
    let mut address = [0_u8; 20];
    address[19] = 0xfe;
    let reader = ConcreteStateReader::open_read_only(Path::new(&path), identity).unwrap();
    let ConcreteRead::Present(account) = reader.account(address).unwrap() else {
        panic!("qualified DPoS account was not present")
    };
    assert_eq!(
        account.physical_rlp,
        decode_hex(
            "f853018c096636510acf94f4f01e9072a0c62767fbe35b09e45975d25132970f8bc5e6614b41e3f3ea51e1f25b77dcf504a07c17ca5f75fbd5264551595c4d8c98ad09464ce93fc772cb521b9dbb05e3e447820bb8"
        )
    );
    let code_hash = account.account.code_hash.unwrap();
    let ConcreteRead::Present(code) = reader.code(code_hash).unwrap() else {
        panic!("qualified DPoS code was not present")
    };
    assert_eq!(code.len(), 3_000);
    assert_eq!(keccak256(&code), code_hash);
    let total_supply = ConcreteStorageKey(keccak256(&[7]));
    assert_eq!(
        reader.storage(address, total_supply).unwrap(),
        ConcreteRead::Present(decode_hex("237465dd4fbad4693966174c"))
    );
    assert_eq!(
        reader.verify_storage_path(address, total_supply).unwrap(),
        ConcreteStoragePath::Member(decode_hex("237465dd4fbad4693966174c"))
    );

    let prior_identity = ConcreteStateIdentity {
        period: FinalChainBlockNumber::new(25_706_948),
        state_root: decode_hex_32(
            "926d41bdd76e2815dff741a33d66142546c57ae6a041e5d8d8cd5445aaf712e2",
        ),
    };
    let prior =
        ConcreteStateReader::open_historical_read_only(Path::new(&path), identity, prior_identity)
            .unwrap();
    assert_eq!(ConcreteStateRead::identity(&prior), prior_identity);
    let ConcreteRead::Present(prior_account) = prior.account(address).unwrap() else {
        panic!("qualified prior DPoS account was not present")
    };
    assert_eq!(prior_account.physical_rlp, account.physical_rlp);
    assert_eq!(
        prior.storage(address, total_supply).unwrap(),
        ConcreteRead::Present(decode_hex("237465dd4fbad4693966174c"))
    );
    assert_eq!(
        prior.verify_storage_path(address, total_supply).unwrap(),
        ConcreteStoragePath::Member(decode_hex("237465dd4fbad4693966174c"))
    );

    let checkpoints = ConcreteCheckpointReaders::open_read_only(
        Path::new(&path),
        identity,
        [prior_identity, identity],
    )
    .unwrap();
    let ConcreteRead::Present(inventory) = checkpoints
        .storage_inventory_at(
            identity,
            address,
            ConcreteStorageInventoryLimits {
                max_nodes: 50_000,
                max_leaves: 50_000,
                max_value_bytes: 32 * 1024 * 1024,
            },
        )
        .unwrap()
    else {
        panic!("qualified DPoS account was not present for inventory")
    };
    assert_eq!(inventory.identity, identity);
    assert_eq!(inventory.address, address);
    assert_eq!(inventory.storage_root, account.account.storage_root);
    assert_eq!(inventory.nodes_visited, 31_164);
    assert_eq!(inventory.entries.len(), 23_278);
    assert_eq!(inventory.value_bytes, 259_077);
    let mut inventory_encoding = Vec::new();
    for entry in &inventory.entries {
        inventory_encoding.extend_from_slice(&entry.hashed_path);
        inventory_encoding.extend_from_slice(&(entry.value.len() as u64).to_be_bytes());
        inventory_encoding.extend_from_slice(&entry.value);
    }
    let inventory_digest = keccak256(&inventory_encoding);
    assert_eq!(
        inventory_digest,
        decode_hex_32("8183fbc4a15113b0b6b85ce5603e2ea449fc43b12bb531bdb48a9596776bd93f")
    );
    assert!(inventory.entries.iter().any(|entry| {
        entry.hashed_path == storage_trie_path(total_supply)
            && entry.value == decode_hex("237465dd4fbad4693966174c")
    }));
    let minted_tokens = ConcreteStorageKey(keccak256(&[6]));
    let yield_key = ConcreteStorageKey(keccak256(&[8]));
    assert_eq!(
        checkpoints
            .storage_at(identity, address, minted_tokens)
            .unwrap(),
        ConcreteRead::Tombstone
    );
    assert_eq!(
        checkpoints
            .verify_storage_path_at(identity, address, minted_tokens)
            .unwrap(),
        ConcreteStoragePath::NonMember
    );
    assert!(
        !inventory
            .entries
            .iter()
            .any(|entry| entry.hashed_path == storage_trie_path(minted_tokens))
    );
    assert_eq!(
        checkpoints
            .storage_at(identity, address, yield_key)
            .unwrap(),
        ConcreteRead::Present(decode_hex("83016db8"))
    );
    assert!(inventory.entries.iter().any(|entry| {
        entry.hashed_path == storage_trie_path(yield_key) && entry.value == decode_hex("83016db8")
    }));
    eprintln!(
        "qualified DPoS live inventory: nodes={}, leaves={}, value_bytes={}, digest={:x}, minted_path={:x}, total_supply_path={:x}, yield_path={:x}",
        inventory.nodes_visited,
        inventory.entries.len(),
        inventory.value_bytes,
        ethereum_types::H256(inventory_digest),
        ethereum_types::H256(storage_trie_path(minted_tokens)),
        ethereum_types::H256(storage_trie_path(total_supply)),
        ethereum_types::H256(storage_trie_path(yield_key)),
    );
}

#[test]
fn reader_rejects_list_fields_in_descriptor_and_account_rows() {
    let period = FinalChainBlockNumber::new(1);
    let address = [6; 20];
    let path = account_version_prefix(address);
    let bytes = physical_account(&[], &[], None, None, 0);
    let canonical = decode_physical_account(&bytes).unwrap();
    let (root, node) = physical_leaf(path, &account_commitment_rlp(&canonical).unwrap(), true);
    let id = ConcreteStateIdentity {
        period,
        state_root: root,
    };
    let mut db = TestDb::new();
    db.put_descriptor(id);
    db.put("2", &root, &node);
    let mut malformed = bytes;
    malformed[3] = 0xc0;
    db.put("3", &versioned_key(path, period), &malformed);
    db.close();
    let reader = ConcreteStateReader::open_read_only(&db.path, id).unwrap();
    assert!(matches!(
        reader.account(address),
        Err(ConcreteReadError::Corrupt(_))
    ));

    let mut db = TestDb::new();
    let mut desc = rlp::RlpStream::new_list(2);
    desc.append(&period.as_u64()).begin_list(32);
    for _ in 0..32 {
        desc.append(&1u8);
    }
    db.db
        .as_ref()
        .unwrap()
        .put(DESCRIPTOR_KEY, desc.out())
        .unwrap();
    db.close();
    let id = ConcreteStateIdentity {
        period,
        state_root: [1; 32],
    };
    assert!(matches!(
        ConcreteStateReader::open_read_only(&db.path, id),
        Err(ConcreteReadError::Corrupt(_))
    ));
}
