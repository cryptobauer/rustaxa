use super::*;

#[test]
fn discarded_preparation_cannot_be_rebound_to_another_marker() {
    let path = TestPath::new();
    let chain_id = [0x10; 32];
    let mut lifecycle = ConcreteStateLifecycle::create_fresh_exclusive(
        &path.0,
        chain_id,
        ConcreteStateMutationBatch::default(),
        Vec::new(),
    )
    .unwrap();
    let observation = lifecycle.observation().unwrap();
    let marker_a = FinalChainConcreteExecutionMarker {
        identity: observation.identity,
        generation: 1,
        plan_hash: [0x11; 32],
        period: 1,
        prior_state: lifecycle_state(observation.committed),
        transactions_hash: [0x12; 32],
        rewards_hash: [0x13; 32],
    };
    let marker_a_rlp = encode_concrete_execution_marker(&marker_a);
    lifecycle.stage_execution(&marker_a_rlp).unwrap();
    let stale = lifecycle
        .prepare(
            FinalChainBlockNumber::new(1),
            ConcreteStateMutationBatch::default(),
        )
        .unwrap();
    lifecycle.discard_execution(&marker_a_rlp).unwrap();

    let marker_b = FinalChainConcreteExecutionMarker {
        plan_hash: [0x21; 32],
        transactions_hash: [0x22; 32],
        rewards_hash: [0x23; 32],
        ..marker_a
    };
    let marker_b_rlp = encode_concrete_execution_marker(&marker_b);
    lifecycle.stage_execution(&marker_b_rlp).unwrap();
    let catalog = Vec::new();
    let catalog_rlp = encode_concrete_storage_catalog(catalog.iter().copied());
    let catalog_hash = concrete_storage_slot_catalog_hash(catalog.iter().copied());
    let projection_hash = [0x24; 32];
    let provenance = FinalChainConcreteStateProvenance {
        identity: marker_b.identity,
        generation: marker_b.generation,
        plan_hash: marker_b.plan_hash,
        committed_state: lifecycle_state(stale.next_identity()),
        transactions_hash: marker_b.transactions_hash,
        rewards_hash: marker_b.rewards_hash,
        projection_hash,
        catalog_hash,
    };
    let approval = ConcreteCommitApproval {
        marker_rlp: marker_b_rlp,
        provenance_rlp: encode_concrete_state_provenance(&provenance),
        catalog_rlp,
        projection_hash,
        catalog_hash,
    };
    assert!(lifecycle.commit_approved(stale, approval).is_err());
}

#[test]
fn ordered_put_then_raw_delete_matches_pinned_tombstone() {
    let path = TestPath::new();
    let chain_id = [0x41; 32];
    let address = address(0xaa);
    let key = storage_key(1);
    let mut lifecycle = ConcreteStateLifecycle::create_fresh_exclusive(
        &path.0,
        chain_id,
        ConcreteStateMutationBatch {
            accounts: vec![ConcreteAccountMutation::Upsert {
                address,
                record: account(1, 100),
            }],
            ..Default::default()
        },
        Vec::new(),
    )
    .unwrap();
    let observed = lifecycle.observation().unwrap();
    let (_marker, marker_rlp) = marker(&observed, 0x42);
    lifecycle.stage_execution(&marker_rlp).unwrap();

    let output = lifecycle
        .apply_observer_phase(ConcreteObserverPhaseDelta {
            storage: vec![
                ConcreteStorageMutation {
                    address,
                    key,
                    value: Some(vec![1]),
                },
                ConcreteStorageMutation {
                    address,
                    key,
                    value: None,
                },
            ],
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        hex::encode(output.identity().state_root),
        "237820c1eb1d743f94d99c8faf766e168377d9c2224b7a08ba3ce62b5ec6f97a"
    );
    assert_eq!(output.changed_accounts().len(), 1);
    {
        let view = lifecycle.prepared_view(&output).unwrap();
        assert_eq!(
            rustaxa_types::concrete_state::execution::ConcreteExecutionRead::storage(
                &view, address, key,
            )
            .unwrap(),
            ConcreteRead::Tombstone
        );
        assert!(matches!(
            rustaxa_types::concrete_state::execution::ConcreteExecutionRead::storage(
                &view,
                address,
                storage_key(9),
            ),
            Err(ConcreteReadError::HistoryUnavailable(identity)) if identity == output.identity()
        ));
    }

    let fixture = ordered_fixture();
    assert_eq!(
        prepared_columns(lifecycle.observer_prepared.as_ref().unwrap()),
        fixture["ordered_put_raw_delete"]["columns"]
    );
    lifecycle.discard_execution(&marker_rlp).unwrap();
    assert!(lifecycle.prepared_view(&output).is_err());
}

#[test]
fn ordered_delete_recreate_preserves_orphans_and_commits_atomically() {
    let path = TestPath::new();
    let chain_id = [0x51; 32];
    let address = address(0xaa);
    let key_one = storage_key(1);
    let key_two = storage_key(2);
    let mut lifecycle = ConcreteStateLifecycle::create_fresh_exclusive(
        &path.0,
        chain_id,
        ConcreteStateMutationBatch::default(),
        Vec::new(),
    )
    .unwrap();
    let observed = lifecycle.observation().unwrap();
    let (marker, marker_rlp) = marker(&observed, 0x52);
    lifecycle.stage_execution(&marker_rlp).unwrap();

    let seed = lifecycle
        .apply_observer_phase(ConcreteObserverPhaseDelta {
            accounts: vec![ConcreteAccountMutation::Upsert {
                address,
                record: account(1, 100),
            }],
            storage: vec![ConcreteStorageMutation {
                address,
                key: key_one,
                value: Some(vec![0x11]),
            }],
            code: Vec::new(),
        })
        .unwrap();
    assert_eq!(
        hex::encode(seed.identity().state_root),
        "e8269fee2b975af999fca4ae0f98390c2b86a727e060065ecaf870aea2cf951b"
    );

    let deleted = lifecycle
        .apply_observer_phase(ConcreteObserverPhaseDelta {
            accounts: vec![ConcreteAccountMutation::Delete { address }],
            ..Default::default()
        })
        .unwrap();
    assert!(lifecycle.prepared_view(&seed).is_err());
    assert_eq!(
        hex::encode(deleted.identity().state_root),
        "56e81f171bcc55a6ff8345e692c0f86e5b48e01b996cadc001622fb5e363b421"
    );
    {
        let deleted_view = lifecycle.prepared_view(&deleted).unwrap();
        assert_eq!(
            rustaxa_types::concrete_state::execution::ConcreteExecutionRead::account(
                &deleted_view,
                address,
            )
            .unwrap(),
            ConcreteRead::Tombstone
        );
        assert_eq!(
            rustaxa_types::concrete_state::execution::ConcreteExecutionRead::storage(
                &deleted_view,
                address,
                key_one,
            )
            .unwrap(),
            ConcreteRead::Present(vec![0x11])
        );
    }

    let recreated = lifecycle
        .apply_observer_phase(ConcreteObserverPhaseDelta {
            accounts: vec![ConcreteAccountMutation::Upsert {
                address,
                record: account(2, 90),
            }],
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        hex::encode(recreated.identity().state_root),
        "d20632b3bf474f10287ff869a0b80dd489127e5410ad726052766f2dd4460a8f"
    );
    {
        let recreated_view = lifecycle.prepared_view(&recreated).unwrap();
        assert_eq!(
            rustaxa_types::concrete_state::execution::ConcreteExecutionRead::storage(
                &recreated_view,
                address,
                key_one,
            )
            .unwrap(),
            ConcreteRead::Present(vec![0x11])
        );
    }

    let contradictory = lifecycle.apply_observer_phase(ConcreteObserverPhaseDelta {
        accounts: vec![ConcreteAccountMutation::Delete { address }],
        storage: vec![ConcreteStorageMutation {
            address,
            key: key_two,
            value: Some(vec![0x22]),
        }],
        ..Default::default()
    });
    assert!(contradictory.is_err());
    assert!(lifecycle.prepared_view(&recreated).is_ok());

    let final_phase = lifecycle
        .apply_observer_phase(ConcreteObserverPhaseDelta {
            storage: vec![ConcreteStorageMutation {
                address,
                key: key_two,
                value: Some(vec![0x22]),
            }],
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        hex::encode(final_phase.identity().state_root),
        "e3e9fcb0c82680f256eba6c039c343bbe2966558caf353a276ef5e3abde87840"
    );
    {
        let final_view = lifecycle.prepared_view(&final_phase).unwrap();
        for (key, value) in [(key_one, 0x11), (key_two, 0x22)] {
            assert_eq!(
                rustaxa_types::concrete_state::execution::ConcreteExecutionRead::storage(
                    &final_view,
                    address,
                    key,
                )
                .unwrap(),
                ConcreteRead::Present(vec![value])
            );
        }
    }
    let fixture = ordered_fixture();
    assert_eq!(
        prepared_columns(lifecycle.observer_prepared.as_ref().unwrap()),
        fixture["delete_recreate"][3]["columns"]
    );

    let orphan_delete = lifecycle
        .apply_observer_phase(ConcreteObserverPhaseDelta {
            storage: vec![ConcreteStorageMutation {
                address,
                key: key_one,
                value: None,
            }],
            ..Default::default()
        })
        .unwrap();
    assert_eq!(orphan_delete.identity(), final_phase.identity());
    assert!(orphan_delete.changed_accounts().is_empty());
    assert!(lifecycle.prepared_view(&final_phase).is_err());
    {
        let orphan_view = lifecycle.prepared_view(&orphan_delete).unwrap();
        assert_eq!(
            rustaxa_types::concrete_state::execution::ConcreteExecutionRead::storage(
                &orphan_view,
                address,
                key_one,
            )
            .unwrap(),
            ConcreteRead::Present(vec![0x11])
        );
    }
    assert_eq!(
        prepared_columns(lifecycle.observer_prepared.as_ref().unwrap()),
        fixture["delete_recreate"][3]["columns"]
    );

    let catalog = vec![
        ConcreteStorageSlot {
            address,
            key: key_one.0,
        },
        ConcreteStorageSlot {
            address,
            key: key_two.0,
        },
    ];
    let approval = approval(&marker, &marker_rlp, orphan_delete.identity(), &catalog);
    let committed = lifecycle
        .commit_observer_approved(orphan_delete, approval)
        .unwrap();
    assert_eq!(
        committed.committed.state_root,
        hex_hash("e3e9fcb0c82680f256eba6c039c343bbe2966558caf353a276ef5e3abde87840")
    );

    let reopened = ConcreteStateLifecycle::open(&path.0, chain_id, committed.committed).unwrap();
    for (name, column) in [("accounts", "6"), ("slots", "7")] {
        let db = &reopened.writer.db;
        let rows: serde_json::Map<_, _> = db
            .iterator_cf(&db.cf_handle(column).unwrap(), rocksdb::IteratorMode::Start)
            .map(|row| {
                let (key, value) = row.unwrap();
                (
                    hex::encode(key),
                    serde_json::Value::String(hex::encode(value)),
                )
            })
            .collect();
        assert_eq!(
            serde_json::Value::Object(rows),
            fixture["delete_recreate"][3]["columns"][name]
        );
    }

    assert_eq!(
        reopened.prior_reader().storage(address, key_one).unwrap(),
        ConcreteRead::Present(vec![0x11])
    );
    assert_eq!(
        reopened.prior_reader().storage(address, key_two).unwrap(),
        ConcreteRead::Present(vec![0x22])
    );
}
