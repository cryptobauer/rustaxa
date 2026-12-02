use super::*;

#[test]
fn creates_stages_recovers_and_atomically_commits_exact_lifecycle() {
    let path = TestPath::new();
    let chain_id = [0x33; 32];
    let address = {
        let mut address = [0_u8; 20];
        address[19] = 0xaa;
        address
    };
    let key = ConcreteStorageKey({
        let mut key = [0_u8; 32];
        key[31] = 1;
        key
    });
    let catalog = vec![ConcreteStorageSlot {
        address,
        key: key.0,
    }];
    let genesis = ConcreteStateMutationBatch {
        accounts: vec![ConcreteAccountMutation::Upsert {
            address,
            record: account(1, 100),
        }],
        storage: vec![ConcreteStorageMutation {
            address,
            key,
            value: Some(vec![0x11]),
        }],
        code: Vec::new(),
    };
    let lifecycle =
        ConcreteStateLifecycle::create_fresh_exclusive(&path.0, chain_id, genesis, catalog.clone())
            .unwrap();
    let genesis_observed = lifecycle.observation().unwrap();
    assert_eq!(genesis_observed.generation, 0);
    assert_eq!(
        hex::encode(genesis_observed.committed.state_root),
        "e8269fee2b975af999fca4ae0f98390c2b86a727e060065ecaf870aea2cf951b"
    );
    assert_ne!(genesis_observed.identity.database_id, [0; 32]);
    assert!(genesis_observed.pending_marker_rlp.is_empty());
    assert_eq!(
        lifecycle.prior_reader().storage(address, key).unwrap(),
        ConcreteRead::Present(vec![0x11])
    );
    drop(lifecycle);
    assert_eq!(
        ConcreteStateLifecycle::inspect_existing(&path.0, chain_id).unwrap(),
        genesis_observed
    );
    let mut lifecycle =
        ConcreteStateLifecycle::open(&path.0, chain_id, genesis_observed.committed).unwrap();

    let marker = FinalChainConcreteExecutionMarker {
        identity: genesis_observed.identity,
        generation: 1,
        plan_hash: [0x44; 32],
        period: 1,
        prior_state: lifecycle_state(genesis_observed.committed),
        transactions_hash: [0x55; 32],
        rewards_hash: [0x66; 32],
    };
    let marker_rlp = encode_concrete_execution_marker(&marker);
    lifecycle.stage_execution(&marker_rlp).unwrap();
    lifecycle.stage_execution(&marker_rlp).unwrap();
    drop(lifecycle);
    let staged = ConcreteStateLifecycle::inspect_existing(&path.0, chain_id).unwrap();
    assert_eq!(staged.committed, genesis_observed.committed);
    assert_eq!(staged.pending_marker_rlp, marker_rlp);

    let mut lifecycle =
        ConcreteStateLifecycle::open(&path.0, chain_id, genesis_observed.committed).unwrap();
    assert_eq!(
        lifecycle.observation().unwrap().pending_marker_rlp,
        marker_rlp
    );
    assert!(lifecycle.discard_execution(&[0xc0]).is_err());
    let retained = lifecycle
        .open_retained_checkpoint(genesis_observed.committed)
        .unwrap();
    let intermediate = lifecycle
        .prepare(
            FinalChainBlockNumber::new(1),
            ConcreteStateMutationBatch {
                storage: vec![ConcreteStorageMutation {
                    address,
                    key,
                    value: Some(vec![0x33]),
                }],
                ..Default::default()
            },
        )
        .unwrap();
    let intermediate_root = intermediate.next_identity().state_root;
    let prepared = lifecycle
        .prepare(
            FinalChainBlockNumber::new(1),
            ConcreteStateMutationBatch {
                storage: vec![ConcreteStorageMutation {
                    address,
                    key,
                    value: Some(vec![0, 0x44]),
                }],
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(
        hex::encode(prepared.next_identity().state_root),
        "b9d139c10bb0fe50e36d00dd6235a3b21b9c7ad871cee485b9af2efefffe10c9"
    );
    assert!(matches!(
        lifecycle.prepared_account(&prepared, address).unwrap(),
        ConcreteRead::Present(_)
    ));
    let catalog_rlp = encode_concrete_storage_catalog(catalog.iter().copied());
    let catalog_hash = concrete_storage_slot_catalog_hash(catalog.iter().copied());
    let projection = b"accepted concrete projection";
    let projection_hash = concrete_state_bytes_digest(projection);
    let provenance = FinalChainConcreteStateProvenance {
        identity: marker.identity,
        generation: marker.generation,
        plan_hash: marker.plan_hash,
        committed_state: lifecycle_state(prepared.next_identity()),
        transactions_hash: marker.transactions_hash,
        rewards_hash: marker.rewards_hash,
        projection_hash,
        catalog_hash,
    };
    let approval = ConcreteCommitApproval {
        marker_rlp: marker_rlp.clone(),
        provenance_rlp: encode_concrete_state_provenance(&provenance),
        catalog_rlp,
        projection_hash,
        catalog_hash,
    };
    assert_eq!(
        retained
            .storage_at(genesis_observed.committed, address, key)
            .unwrap(),
        ConcreteRead::Present(vec![0x11])
    );
    let old_account = retained
        .account_at(genesis_observed.committed, address)
        .unwrap();
    assert!(matches!(old_account, ConcreteRead::Present(_)));
    assert_eq!(
        retained
            .account_at(genesis_observed.committed, [0x99; 20])
            .unwrap(),
        ConcreteRead::Absent
    );
    assert_eq!(
        retained
            .verify_storage_path_at(genesis_observed.committed, address, key)
            .unwrap(),
        ConcreteStoragePath::Member(vec![0x11])
    );
    let limits = super::super::super::reader::ConcreteStorageInventoryLimits {
        max_nodes: 100,
        max_leaves: 100,
        max_value_bytes: 1000,
    };
    let ConcreteRead::Present(old_inventory) = retained
        .storage_inventory_at(genesis_observed.committed, address, limits)
        .unwrap()
    else {
        panic!("old inventory is absent");
    };
    assert_eq!(old_inventory.entries.len(), 1);
    assert_eq!(old_inventory.entries[0].value, vec![0x11]);
    let db = lifecycle.writer.db.clone();
    let committed = lifecycle.commit_approved(prepared, approval).unwrap();
    let cf = db.cf_handle("5").unwrap();
    db.flush_cf(&cf).unwrap();
    db.compact_range_cf::<&[u8], &[u8]>(&cf, None, None);
    let owner = super::super::super::reader::ReadOwner::snapshot(db.clone()).unwrap();
    let fresh = super::super::super::reader::ConcreteCheckpointReaders::from_owner(
        owner,
        committed.committed,
        [committed.committed],
    )
    .unwrap();
    assert_eq!(
        retained
            .storage_at(genesis_observed.committed, address, key)
            .unwrap(),
        ConcreteRead::Present(vec![0x11])
    );
    assert_eq!(
        fresh.storage_at(committed.committed, address, key).unwrap(),
        ConcreteRead::Present(vec![0, 0x44])
    );
    assert_eq!(
        retained
            .account_at(genesis_observed.committed, address)
            .unwrap(),
        old_account
    );
    let ConcreteRead::Present(fresh_account) =
        fresh.account_at(committed.committed, address).unwrap()
    else {
        panic!("fresh account is absent");
    };
    assert_eq!(
        fresh
            .verify_storage_path_at(committed.committed, address, key)
            .unwrap(),
        ConcreteStoragePath::Member(vec![0, 0x44])
    );
    assert_eq!(
        retained
            .verify_storage_path_at(genesis_observed.committed, address, key)
            .unwrap(),
        ConcreteStoragePath::Member(vec![0x11])
    );
    assert_eq!(
        retained
            .storage_inventory_at(genesis_observed.committed, address, limits)
            .unwrap(),
        ConcreteRead::Present(old_inventory)
    );
    let ConcreteRead::Present(inventory) = fresh
        .storage_inventory_at(committed.committed, address, limits)
        .unwrap()
    else {
        panic!("fresh inventory is absent");
    };
    assert_eq!(inventory.entries.len(), 1);
    assert_eq!(inventory.entries[0].value, vec![0, 0x44]);
    let forged = ConcreteStateIdentity {
        period: genesis_observed.committed.period,
        state_root: [0x77; 32],
    };
    let owner = super::super::super::reader::ReadOwner::snapshot(db.clone()).unwrap();
    assert!(
        super::super::super::reader::ConcreteCheckpointReaders::from_owner(
            owner,
            committed.committed,
            [committed.committed, forged]
        )
        .is_err()
    );

    let absent_key = ConcreteStorageKey([0x99; 32]);
    let tombstone_key = super::super::super::codec::versioned_key(
        super::super::super::codec::storage_version_prefix(address, absent_key),
        committed.committed.period,
    );
    let values = db.cf_handle("5").unwrap();
    db.put_cf(&values, tombstone_key, []).unwrap();
    let owner = super::super::super::reader::ReadOwner::snapshot(db.clone()).unwrap();
    let tombstone = super::super::super::reader::ConcreteCheckpointReaders::from_owner(
        owner,
        committed.committed,
        [committed.committed],
    )
    .unwrap();
    assert_eq!(
        tombstone
            .storage_at(committed.committed, address, absent_key)
            .unwrap(),
        ConcreteRead::Tombstone
    );
    assert_eq!(
        tombstone
            .verify_storage_path_at(committed.committed, address, absent_key)
            .unwrap(),
        ConcreteStoragePath::NonMember
    );
    assert!(matches!(
        fresh.storage_at(committed.committed, address, absent_key),
        Err(ConcreteReadError::HistoryUnavailable(_))
    ));
    drop(tombstone);
    db.delete_cf(&values, tombstone_key).unwrap();

    let storage_root = fresh_account.account.storage_root.unwrap();
    let nodes = db.cf_handle("4").unwrap();
    let node = db.get_cf(&nodes, storage_root).unwrap().unwrap();
    db.delete_cf(&nodes, storage_root).unwrap();
    let owner = super::super::super::reader::ReadOwner::snapshot(db.clone()).unwrap();
    let missing = super::super::super::reader::ConcreteCheckpointReaders::from_owner(
        owner,
        committed.committed,
        [committed.committed],
    )
    .unwrap();
    assert!(matches!(
        missing.verify_storage_path_at(committed.committed, address, key),
        Err(ConcreteReadError::HistoryUnavailable(_))
    ));
    drop(missing);
    db.put_cf(&nodes, storage_root, [0xff]).unwrap();
    let owner = super::super::super::reader::ReadOwner::snapshot(db.clone()).unwrap();
    let corrupt = super::super::super::reader::ConcreteCheckpointReaders::from_owner(
        owner,
        committed.committed,
        [committed.committed],
    )
    .unwrap();
    assert!(matches!(
        corrupt.verify_storage_path_at(committed.committed, address, key),
        Err(ConcreteReadError::Corrupt(_))
    ));
    drop(corrupt);
    db.put_cf(&nodes, storage_root, node).unwrap();
    drop(retained);
    drop(fresh);
    drop(db);
    assert_eq!(committed.generation, 1);
    assert!(committed.pending_marker_rlp.is_empty());
    assert_eq!(
        ConcreteStateLifecycle::inspect_existing(&path.0, chain_id).unwrap(),
        committed
    );

    let mut lifecycle =
        ConcreteStateLifecycle::open(&path.0, chain_id, committed.committed).unwrap();
    assert_eq!(lifecycle.observation().unwrap(), committed);
    let nodes = lifecycle.writer.db.cf_handle("2").unwrap();
    assert!(
        lifecycle
            .writer
            .db
            .get_cf(&nodes, intermediate_root)
            .unwrap()
            .is_some()
    );
    assert_eq!(
        lifecycle.prior_reader().storage(address, key).unwrap(),
        ConcreteRead::Present(vec![0, 0x44])
    );

    let discard_marker = FinalChainConcreteExecutionMarker {
        identity: committed.identity,
        generation: 2,
        plan_hash: [0x77; 32],
        period: 2,
        prior_state: lifecycle_state(committed.committed),
        transactions_hash: [0x88; 32],
        rewards_hash: [0x99; 32],
    };
    let discard_rlp = encode_concrete_execution_marker(&discard_marker);
    lifecycle.stage_execution(&discard_rlp).unwrap();
    lifecycle.discard_execution(&discard_rlp).unwrap();
    assert!(
        lifecycle
            .observation()
            .unwrap()
            .pending_marker_rlp
            .is_empty()
    );
}
