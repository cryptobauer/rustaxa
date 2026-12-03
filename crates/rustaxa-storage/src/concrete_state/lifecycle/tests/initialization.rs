use super::*;

#[cfg(feature = "synthetic-fixtures")]
#[test]
fn synthetic_nonzero_initialization_computes_root_and_preserves_strict_history() {
    let path = TestPath::new();
    let address = [0xaa; 20];
    let key = ConcreteStorageKey([1; 32]);
    let initial = ConcreteStateMutationBatch {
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
    let catalog = vec![ConcreteStorageSlot {
        address,
        key: key.0,
    }];
    let chain = [0x33; 32];
    assert!(
        ConcreteStateLifecycle::create_synthetic_exclusive(
            &path.0,
            chain,
            0.into(),
            initial.clone(),
            catalog.clone()
        )
        .is_err()
    );
    assert!(!path.0.exists());
    let owner = ConcreteStateLifecycle::create_synthetic_exclusive(
        &path.0,
        chain,
        25_706_889.into(),
        initial.clone(),
        catalog.clone(),
    )
    .unwrap();
    let observed = owner.observation().unwrap();
    assert_eq!(observed.committed.period.as_u64(), 25_706_889);
    assert_eq!(observed.generation, 0);
    assert!(observed.pending_marker_rlp.is_empty());
    assert_eq!(
        owner.prior_reader().storage(address, key).unwrap(),
        ConcreteRead::Present(vec![0x11])
    );
    drop(owner);
    assert!(
        ConcreteStateLifecycle::create_synthetic_exclusive(
            &path.0,
            chain,
            25_706_889.into(),
            initial.clone(),
            catalog.clone()
        )
        .is_err()
    );
    let reopened = ConcreteStateLifecycle::open(&path.0, chain, observed.committed).unwrap();
    assert_eq!(reopened.observation().unwrap(), observed);
    drop(reopened);
    let genesis_path = TestPath::new();
    let genesis =
        ConcreteStateLifecycle::create_fresh_exclusive(&genesis_path.0, chain, initial, catalog)
            .unwrap();
    // Trie content is independent of the physical row version coordinate.
    assert_eq!(
        genesis.observation().unwrap().committed.state_root,
        observed.committed.state_root
    );
    let old = super::super::super::ConcreteStateReader::open_historical_read_only(
        &path.0,
        observed.committed,
        ConcreteStateIdentity {
            period: 25_706_888.into(),
            state_root: observed.committed.state_root,
        },
    )
    .unwrap();
    assert!(matches!(
        old.account(address),
        Err(ConcreteReadError::HistoryUnavailable(_))
    ));
}

#[test]
fn inspection_rejects_foreign_chain_and_missing_or_corrupt_metadata() {
    let missing = TestPath::new();
    let chain_id = [0x31; 32];
    let lifecycle = ConcreteStateLifecycle::create_fresh_exclusive(
        &missing.0,
        chain_id,
        ConcreteStateMutationBatch::default(),
        Vec::new(),
    )
    .unwrap();
    drop(lifecycle);

    assert!(matches!(
        ConcreteStateLifecycle::inspect_existing(&missing.0, [0x32; 32]),
        Err(ConcreteReadError::Corrupt(reason))
            if reason == "concrete lifecycle chain identity mismatch"
    ));
    mutate_default(&missing.0, PROVENANCE_KEY, None);
    assert!(ConcreteStateLifecycle::inspect_existing(&missing.0, chain_id).is_err());

    let corrupt_path = TestPath::new();
    let lifecycle = ConcreteStateLifecycle::create_fresh_exclusive(
        &corrupt_path.0,
        chain_id,
        ConcreteStateMutationBatch::default(),
        Vec::new(),
    )
    .unwrap();
    let observed = lifecycle.observation().unwrap();
    drop(lifecycle);
    mutate_default(&corrupt_path.0, CATALOG_KEY, Some(&[0xff]));
    assert!(ConcreteStateLifecycle::inspect_existing(&corrupt_path.0, chain_id).is_err());
    mutate_default(&corrupt_path.0, CATALOG_KEY, Some(&observed.catalog_rlp));
    let mismatched = ConcreteStateIdentity {
        period: FinalChainBlockNumber::new(1),
        state_root: observed.committed.state_root,
    };
    mutate_default(
        &corrupt_path.0,
        DESCRIPTOR_KEY,
        Some(&encode_descriptor(mismatched)),
    );
    assert!(ConcreteStateLifecycle::inspect_existing(&corrupt_path.0, chain_id).is_err());
    mutate_default(
        &corrupt_path.0,
        DESCRIPTOR_KEY,
        Some(&encode_descriptor(observed.committed)),
    );
    mutate_default(&corrupt_path.0, PENDING_KEY, Some(&[]));
    assert!(ConcreteStateLifecycle::inspect_existing(&corrupt_path.0, chain_id).is_err());
}

#[test]
fn exclusive_creation_and_monotonic_catalog_fail_closed() {
    let path = TestPath::new();
    let chain_id = [1; 32];
    let lifecycle = ConcreteStateLifecycle::create_fresh_exclusive(
        &path.0,
        chain_id,
        ConcreteStateMutationBatch::default(),
        vec![ConcreteStorageSlot {
            address: [2; 20],
            key: [3; 32],
        }],
    )
    .unwrap();
    assert!(matches!(
        ConcreteStateLifecycle::create_fresh_exclusive(
            &path.0,
            chain_id,
            ConcreteStateMutationBatch::default(),
            Vec::new(),
        ),
        Err(ConcreteReadError::Io(_))
    ));

    let observation = lifecycle.observation().unwrap();
    let marker = FinalChainConcreteExecutionMarker {
        identity: observation.identity,
        generation: 1,
        plan_hash: [4; 32],
        period: 1,
        prior_state: lifecycle_state(observation.committed),
        transactions_hash: [5; 32],
        rewards_hash: [6; 32],
    };
    let marker_rlp = encode_concrete_execution_marker(&marker);
    let mut lifecycle = lifecycle;
    lifecycle.stage_execution(&marker_rlp).unwrap();
    let prepared = lifecycle
        .prepare(
            FinalChainBlockNumber::new(1),
            ConcreteStateMutationBatch::default(),
        )
        .unwrap();
    let empty_catalog = Vec::new();
    let catalog_rlp = encode_concrete_storage_catalog(empty_catalog.iter().copied());
    let catalog_hash = concrete_storage_slot_catalog_hash(empty_catalog.iter().copied());
    let projection_hash = [7; 32];
    let provenance = FinalChainConcreteStateProvenance {
        identity: marker.identity,
        generation: 1,
        plan_hash: marker.plan_hash,
        committed_state: lifecycle_state(prepared.next_identity()),
        transactions_hash: marker.transactions_hash,
        rewards_hash: marker.rewards_hash,
        projection_hash,
        catalog_hash,
    };
    let approval = ConcreteCommitApproval {
        marker_rlp,
        provenance_rlp: encode_concrete_state_provenance(&provenance),
        catalog_rlp,
        projection_hash,
        catalog_hash,
    };
    assert!(lifecycle.commit_approved(prepared, approval).is_err());
}
