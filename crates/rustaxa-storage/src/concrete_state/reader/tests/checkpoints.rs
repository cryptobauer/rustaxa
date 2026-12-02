use super::*;

#[test]
fn checkpoint_readers_pin_exact_current_and_historical_identities() {
    let address = [0x42; 20];
    let account_path = account_version_prefix(address);
    let prior_period = FinalChainBlockNumber::new(16);
    let current_period = FinalChainBlockNumber::new(17);
    let code = vec![0x60, 0, 0x60, 1, 1];
    let code_hash = keccak256(&code);
    let prior_bytes = physical_account(&[1], &[2], None, Some(code_hash), code.len() as u64);
    let current_bytes = physical_account(&[2], &[3], None, Some(code_hash), code.len() as u64);
    let prior_account = decode_physical_account(&prior_bytes).unwrap();
    let current_account = decode_physical_account(&current_bytes).unwrap();
    let (prior_root, prior_node) = physical_leaf(
        account_path,
        &account_commitment_rlp(&prior_account).unwrap(),
        true,
    );
    let (current_root, current_node) = physical_leaf(
        account_path,
        &account_commitment_rlp(&current_account).unwrap(),
        true,
    );
    let prior = ConcreteStateIdentity {
        period: prior_period,
        state_root: prior_root,
    };
    let current = ConcreteStateIdentity {
        period: current_period,
        state_root: current_root,
    };
    let mut database = TestDb::new();
    database.put_descriptor(current);
    database.put("2", &prior_root, &prior_node);
    database.put("2", &current_root, &current_node);
    database.put(
        "3",
        &versioned_key(account_path, prior_period),
        &prior_bytes,
    );
    database.put(
        "3",
        &versioned_key(account_path, current_period),
        &current_bytes,
    );
    database.put("1", &code_hash, &code);
    database.close();

    let readers =
        ConcreteCheckpointReaders::open_read_only(&database.path, current, [current, prior])
            .unwrap();
    assert_eq!(readers.committed_identity(), current);
    assert_eq!(readers.retained_identities(), vec![prior, current]);
    let ConcreteRead::Present(prior_read) = readers.account_at(prior, address).unwrap() else {
        panic!("prior account was not present")
    };
    let ConcreteRead::Present(current_read) = readers.account_at(current, address).unwrap() else {
        panic!("current account was not present")
    };
    assert_eq!(prior_read.physical_rlp, prior_bytes);
    assert_eq!(current_read.physical_rlp, current_bytes);
    assert_eq!(
        readers.code_at(prior, code_hash).unwrap(),
        ConcreteRead::Present(code)
    );

    let unlisted = ConcreteStateIdentity {
        period: prior_period,
        state_root: [0x77; 32],
    };
    let slot = ConcreteStorageKey([9; 32]);
    assert_eq!(
        readers.account_at(unlisted, address),
        Err(ConcreteReadError::HistoryUnavailable(unlisted))
    );
    assert_eq!(
        readers.storage_at(unlisted, address, slot),
        Err(ConcreteReadError::HistoryUnavailable(unlisted))
    );
    assert_eq!(
        readers.verify_storage_path_at(unlisted, address, slot),
        Err(ConcreteReadError::HistoryUnavailable(unlisted))
    );
    assert_eq!(
        readers.code_at(unlisted, code_hash),
        Err(ConcreteReadError::HistoryUnavailable(unlisted))
    );
    assert_eq!(
        readers.code_at(prior, [0x55; 32]),
        Err(ConcreteReadError::HistoryUnavailable(prior))
    );
}

#[test]
fn checkpoint_readers_reject_ambiguous_or_unverified_identity_sets() {
    let prior = ConcreteStateIdentity {
        period: FinalChainBlockNumber::new(8),
        state_root: empty_trie_root(),
    };
    let current = ConcreteStateIdentity {
        period: FinalChainBlockNumber::new(9),
        state_root: empty_trie_root(),
    };
    let future = ConcreteStateIdentity {
        period: FinalChainBlockNumber::new(10),
        state_root: empty_trie_root(),
    };
    let inaccessible = ConcreteStateIdentity {
        period: prior.period,
        state_root: [0x99; 32],
    };
    let wrong_current = ConcreteStateIdentity {
        period: current.period,
        state_root: [0x88; 32],
    };
    let mut database = TestDb::new();
    database.put_descriptor(current);
    database.close();

    assert!(matches!(
        ConcreteCheckpointReaders::open_read_only(&database.path, current, [prior]),
        Err(ConcreteReadError::Corrupt(_))
    ));
    assert!(matches!(
        ConcreteCheckpointReaders::open_read_only(&database.path, current, [current, prior, prior]),
        Err(ConcreteReadError::Corrupt(_))
    ));
    assert!(matches!(
        ConcreteCheckpointReaders::open_read_only(
            &database.path,
            current,
            [current, prior, inaccessible]
        ),
        Err(ConcreteReadError::Corrupt(_))
    ));
    assert!(matches!(
        ConcreteCheckpointReaders::open_read_only(&database.path, current, [current, future]),
        Err(ConcreteReadError::FuturePeriod { .. })
    ));
    assert!(matches!(
        ConcreteCheckpointReaders::open_read_only(&database.path, wrong_current, [wrong_current]),
        Err(ConcreteReadError::IdentityMismatch { .. })
    ));
    assert_eq!(
        ConcreteCheckpointReaders::open_read_only(&database.path, current, [current, inaccessible])
            .err(),
        Some(ConcreteReadError::HistoryUnavailable(inaccessible))
    );
}

#[test]
fn checkpoint_inventory_returns_only_complete_authenticated_live_leaves() {
    let period = FinalChainBlockNumber::new(17);
    let address = [0x42; 20];
    let slot = ConcreteStorageKey([0x24; 32]);
    let storage_value = vec![1, 3, 3, 7];
    let hashed_path = storage_trie_path(slot);
    let (storage_root, storage_node) = physical_leaf(hashed_path, &storage_value, false);
    let account_bytes = physical_account(&[1], &[2], Some(storage_root), None, 0);
    let account = decode_physical_account(&account_bytes).unwrap();
    let account_path = account_version_prefix(address);
    let (state_root, account_node) = physical_leaf(
        account_path,
        &account_commitment_rlp(&account).unwrap(),
        true,
    );
    let identity = ConcreteStateIdentity { period, state_root };
    let mut database = TestDb::new();
    database.put_descriptor(identity);
    database.put("2", &state_root, &account_node);
    database.put("3", &versioned_key(account_path, period), &account_bytes);
    database.put("4", &storage_root, &storage_node);
    database.put(
        "5",
        &versioned_key(storage_version_prefix(address, slot), period),
        &storage_value,
    );
    database.close();

    let readers =
        ConcreteCheckpointReaders::open_read_only(&database.path, identity, [identity]).unwrap();
    let limits = ConcreteStorageInventoryLimits {
        max_nodes: 1,
        max_leaves: 1,
        max_value_bytes: storage_value.len() as u64,
    };
    assert_eq!(
        readers.storage_inventory_at(identity, address, limits),
        Ok(ConcreteRead::Present(ConcreteStorageInventory {
            identity,
            address,
            storage_root: Some(storage_root),
            nodes_visited: 1,
            value_bytes: storage_value.len() as u64,
            entries: vec![ConcreteStorageInventoryEntry {
                hashed_path,
                value: storage_value,
            }],
        }))
    );
    assert_eq!(
        readers.storage_inventory_at(
            identity,
            address,
            ConcreteStorageInventoryLimits {
                max_nodes: 0,
                ..limits
            },
        ),
        Err(ConcreteStorageInventoryError::LimitExceeded {
            resource: ConcreteStorageInventoryResource::Nodes,
            limit: 0,
            required: 1,
        })
    );
    let unlisted = ConcreteStateIdentity {
        period,
        state_root: [0x55; 32],
    };
    assert_eq!(
        readers.storage_inventory_at(unlisted, address, limits),
        Err(ConcreteStorageInventoryError::Read(
            ConcreteReadError::HistoryUnavailable(unlisted)
        ))
    );
    assert_eq!(
        readers.storage_inventory_at(identity, [0x99; 20], limits),
        Ok(ConcreteRead::Absent)
    );
}
