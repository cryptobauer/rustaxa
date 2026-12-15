use super::*;

#[test]
fn borrowed_probe_isolates_preparation_and_preserves_owner_database() {
    use rustaxa_types::concrete_state::execution::ConcreteExecutionRead;
    let path = TestPath::new();
    let chain = [0x93; 32];
    let address = [0x94; 20];
    let mut owner = ConcreteStateLifecycle::create_fresh_exclusive(
        &path.0,
        chain,
        ConcreteStateMutationBatch::default(),
        Vec::new(),
    )
    .unwrap();
    std::sync::Arc::get_mut(&mut owner.writer.db)
        .unwrap()
        .create_cf("probe_empty", &rocksdb::Options::default())
        .unwrap();
    std::sync::Arc::get_mut(&mut owner.writer.db)
        .unwrap()
        .create_cf("probe_extra", &rocksdb::Options::default())
        .unwrap();
    owner
        .writer
        .db
        .put_cf(
            &owner.writer.db.cf_handle("probe_extra").unwrap(),
            b"wal-only",
            b"keep",
        )
        .unwrap();
    let rows = |owner: &ConcreteStateLifecycle| {
        let mut columns = DB::list_cf(&rocksdb::Options::default(), &path.0).unwrap();
        columns.sort();
        columns
            .into_iter()
            .map(|name| {
                let cf = owner.writer.db.cf_handle(&name).unwrap();
                let values: Vec<_> = owner
                    .writer
                    .db
                    .iterator_cf(&cf, rocksdb::IteratorMode::Start)
                    .map(|row| {
                        let (k, v) = row.unwrap();
                        (k.to_vec(), v.to_vec())
                    })
                    .collect();
                (name, values)
            })
            .collect::<Vec<_>>()
    };
    let wal = || {
        std::fs::read_dir(&path.0)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "log"))
            .map(|p| {
                (
                    p.file_name().unwrap().to_owned(),
                    std::fs::read(&p).unwrap(),
                )
            })
            .collect::<BTreeMap<_, _>>()
    };
    let before = owner.observation().unwrap();
    let before_rows = rows(&owner);
    let before_wal = wal();
    assert!(!before_wal.is_empty());
    assert!(
        before_rows
            .iter()
            .any(|(name, values)| name == "probe_empty" && values.is_empty())
    );
    let expected = owner
        .writer
        .prepare_observer_phase(
            1.into(),
            None,
            ConcreteObserverPhaseDelta {
                accounts: vec![ConcreteAccountMutation::Upsert {
                    address,
                    record: account(1, 10),
                }],
                ..Default::default()
            },
        )
        .unwrap();
    let owner_token = owner.writer.prepared_token(&expected).unwrap();
    {
        let mut first = owner.borrow_execution_probe().unwrap();
        let mut second = owner.borrow_execution_probe().unwrap();
        assert_eq!(first.committed_identity(), before.committed);
        assert_eq!(first.historical_identity(), before.committed);
        first
            .prepare_observer_phase(ConcreteObserverPhaseDelta {
                accounts: vec![ConcreteAccountMutation::Upsert {
                    address,
                    record: account(1, 10),
                }],
                ..Default::default()
            })
            .unwrap();
        let root = first.current_view().unwrap().identity();
        assert_eq!(root, expected.next_identity());
        assert!(matches!(
            second.current_view().unwrap().account(address).unwrap(),
            ConcreteRead::Absent
        ));
        second
            .prepare_observer_phase(ConcreteObserverPhaseDelta {
                accounts: vec![ConcreteAccountMutation::Upsert {
                    address,
                    record: account(2, 20),
                }],
                ..Default::default()
            })
            .unwrap();
        assert_ne!(second.current_view().unwrap().identity(), root);
        first
            .prepare_observer_phase(ConcreteObserverPhaseDelta {
                accounts: vec![ConcreteAccountMutation::Delete { address }],
                ..Default::default()
            })
            .unwrap();
        let deleted = first.current_view().unwrap().identity();
        assert_eq!(
            first.current_view().unwrap().account(address).unwrap(),
            ConcreteRead::Tombstone
        );
        assert!(
            first
                .prepare_observer_phase(ConcreteObserverPhaseDelta {
                    code: vec![super::super::super::writer::ConcreteCodeInsertion {
                        code_hash: [0; 32],
                        code: vec![1]
                    }],
                    ..Default::default()
                })
                .is_err()
        );
        assert_eq!(first.current_view().unwrap().identity(), deleted);
        assert_eq!(owner.writer.prepared_token(&expected).unwrap(), owner_token);
        assert_eq!(owner.observation().unwrap(), before);
        assert_eq!(rows(&owner), before_rows);
        assert_eq!(wal(), before_wal);
    }
    assert_eq!(owner.writer.prepared_token(&expected).unwrap(), owner_token);
    assert!(owner.borrow_execution_probe().is_ok());
    assert_eq!(owner.observation().unwrap(), before);
    assert_eq!(rows(&owner), before_rows);
    let (marker, marker_rlp) = marker(&before, 0x95);
    owner.stage_execution(&marker_rlp).unwrap();
    let output = owner
        .apply_observer_phase(ConcreteObserverPhaseDelta::default())
        .unwrap();
    let approval = approval(&marker, &marker_rlp, output.identity(), &[]);
    let committed = owner.commit_observer_approved(output, approval).unwrap();
    let reopened = ConcreteStateLifecycle::open(&path.0, chain, committed.committed).unwrap();
    assert_eq!(reopened.observation().unwrap(), committed);
}

#[test]
fn borrowed_probe_refuses_dirty_and_poisoned_owner() {
    let path = TestPath::new();
    let mut owner = ConcreteStateLifecycle::create_fresh_exclusive(
        &path.0,
        [0x96; 32],
        ConcreteStateMutationBatch::default(),
        Vec::new(),
    )
    .unwrap();
    let before = owner.observation().unwrap();
    let (marker, marker_rlp) = marker(&before, 0x97);
    owner.pending = Some(marker);
    assert!(owner.borrow_execution_probe().is_err());
    owner.pending = None;
    owner.pending_rlp = marker_rlp;
    assert!(owner.borrow_execution_probe().is_err());
    owner.pending_rlp.clear();
    owner.legacy_prepared = true;
    assert!(owner.borrow_execution_probe().is_err());
    owner.legacy_prepared = false;
    owner.observer_prepared = Some(
        owner
            .writer
            .prepare_observer_phase(1.into(), None, ConcreteObserverPhaseDelta::default())
            .unwrap(),
    );
    assert!(owner.borrow_execution_probe().is_err());
    owner.observer_prepared = None;
    owner.intermediate_content.insert(
        RowKey {
            column: "1",
            key: vec![1].into(),
        },
        vec![1],
    );
    assert!(owner.borrow_execution_probe().is_err());
    owner.intermediate_content.clear();
    owner.poisoned = true;
    assert!(owner.borrow_execution_probe().is_err());
    owner.poisoned = false;
    assert_eq!(owner.observation().unwrap(), before);
    assert!(owner.borrow_execution_probe().is_ok());
}

#[test]
fn retained_snapshot_keeps_code_absence_and_owner_lifetime() {
    let path = TestPath::new();
    let chain = [0x36; 32];
    let mut lifecycle = ConcreteStateLifecycle::create_fresh_exclusive(
        &path.0,
        chain,
        ConcreteStateMutationBatch::default(),
        Vec::new(),
    )
    .unwrap();
    let committed = lifecycle.observation().unwrap().committed;
    let source = lifecycle.reader_source();
    let old_reader = source.at_committed(committed).unwrap();
    let old = lifecycle.open_retained_checkpoint(committed).unwrap();
    let code = b"future snapshot code";
    let hash = super::super::super::codec::keccak256(code);
    assert!(matches!(
        old.code_at(committed, hash),
        Err(ConcreteReadError::HistoryUnavailable(_))
    ));
    let cf = lifecycle.writer.db.cf_handle("1").unwrap();
    lifecycle.writer.db.put_cf(&cf, hash, code).unwrap();
    lifecycle.writer.db.flush_cf(&cf).unwrap();
    lifecycle
        .writer
        .db
        .compact_range_cf::<&[u8], &[u8]>(&cf, None, None);
    let fresh = lifecycle.open_retained_checkpoint(committed).unwrap();
    assert!(matches!(
        old.code_at(committed, hash),
        Err(ConcreteReadError::HistoryUnavailable(_))
    ));
    assert_eq!(
        fresh.code_at(committed, hash).unwrap(),
        ConcreteRead::Present(code.to_vec())
    );
    assert!(matches!(
        old_reader.code(hash),
        Err(ConcreteReadError::HistoryUnavailable(_))
    ));
    assert_eq!(
        source.at_committed(committed).unwrap().code(hash).unwrap(),
        ConcreteRead::Present(code.to_vec())
    );
    let catalog = lifecycle.catalog_rlp.clone();
    lifecycle.writer.db.put(CATALOG_KEY, [0xff]).unwrap();
    assert!(lifecycle.open_retained_checkpoint(committed).is_err());
    assert!(matches!(
        old.code_at(committed, hash),
        Err(ConcreteReadError::HistoryUnavailable(_))
    ));
    assert_eq!(
        fresh.code_at(committed, hash).unwrap(),
        ConcreteRead::Present(code.to_vec())
    );
    lifecycle.writer.db.put(CATALOG_KEY, catalog).unwrap();
    let owner =
        super::super::super::reader::ReadOwner::snapshot(lifecycle.writer.db.clone()).unwrap();
    assert!(
        super::super::super::reader::ConcreteCheckpointReaders::from_owner(
            owner,
            committed,
            [committed, committed]
        )
        .is_err()
    );
    let owner =
        super::super::super::reader::ReadOwner::snapshot(lifecycle.writer.db.clone()).unwrap();
    assert!(
        super::super::super::reader::ConcreteCheckpointReaders::from_owner(owner, committed, [])
            .is_err()
    );
    let future = ConcreteStateIdentity {
        period: 1.into(),
        state_root: committed.state_root,
    };
    assert!(lifecycle.open_retained_checkpoint(future).is_err());
    let wrong = ConcreteStateIdentity {
        period: committed.period,
        state_root: [0x77; 32],
    };
    assert!(lifecycle.open_retained_checkpoint(wrong).is_err());
    lifecycle.poisoned = true;
    assert!(lifecycle.open_retained_checkpoint(committed).is_err());
    drop(source);
    drop(old_reader);
    drop(lifecycle);
    assert!(matches!(
        old.code_at(committed, hash),
        Err(ConcreteReadError::HistoryUnavailable(_))
    ));
    drop(old);
    drop(fresh);
    assert_eq!(
        ConcreteStateLifecycle::inspect_existing(&path.0, chain)
            .unwrap()
            .committed,
        committed
    );
    drop(ConcreteStateLifecycle::open(&path.0, chain, committed).unwrap());
}
