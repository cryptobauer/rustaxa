use super::*;

#[test]
fn probe_prior_code_checks_hash_and_missing_history() {
    use rustaxa_types::concrete_state::execution::ConcreteExecutionRead;
    let database = TestDb::new();
    let (_, committed, _) = seed_two_periods(&database, [0x66; 20]);
    let code = vec![0x60, 3, 0];
    let code_hash = keccak256(&code);
    let writer = ConcreteStateWriter::open(&database.path, committed).unwrap();
    let prepared = writer
        .prepare(
            committed.period.checked_next().unwrap(),
            ConcreteStateMutationBatch {
                code: vec![ConcreteCodeInsertion {
                    code_hash,
                    code: code.clone(),
                }],
                ..Default::default()
            },
        )
        .unwrap();
    writer.persist_contents(&prepared).unwrap();
    writer
        .publish_descriptor_for_reopen_test(&prepared)
        .unwrap();
    let committed = prepared.next_identity();
    drop(writer);
    let mut probe =
        ConcreteExecutionProbe::open_read_only(&database.path, committed, committed).unwrap();
    assert_eq!(
        probe.current_view().unwrap().code(code_hash).unwrap(),
        ConcreteRead::Present(code.clone())
    );
    assert!(
        matches!(probe.current_view().unwrap().code([0x88; 32]), Err(ConcreteReadError::HistoryUnavailable(id)) if id == committed)
    );
    probe
        .prepare_observer_phase(ConcreteObserverPhaseDelta::default())
        .unwrap();
    assert_eq!(
        probe.current_view().unwrap().code(code_hash).unwrap(),
        ConcreteRead::Present(code)
    );
    drop(probe);
    let db = open_existing_database(&database.path, false).unwrap();
    db.put_cf(&db.cf_handle("1").unwrap(), code_hash, [0xff])
        .unwrap();
    drop(db);
    let mut probe =
        ConcreteExecutionProbe::open_read_only(&database.path, committed, committed).unwrap();
    assert!(matches!(
        probe.current_view().unwrap().code(code_hash),
        Err(ConcreteReadError::Corrupt(_))
    ));
    probe
        .prepare_observer_phase(ConcreteObserverPhaseDelta::default())
        .unwrap();
    assert!(matches!(
        probe.current_view().unwrap().code(code_hash),
        Err(ConcreteReadError::Corrupt(_))
    ));
}

#[test]
fn probe_read_only_preserves_all_columns_wal_and_reopen() {
    use rustaxa_types::concrete_state::execution::ConcreteExecutionRead;
    let database = TestDb::new();
    let address = [0x65; 20];
    let (_, committed, committed_account) = seed_two_periods(&database, address);
    let options = Options::default();
    let columns = DB::list_cf(&options, &database.path).unwrap();
    let descriptors = columns
        .iter()
        .map(|name| ColumnFamilyDescriptor::new(name, Options::default()));
    let mut db = DB::open_cf_descriptors(&options, &database.path, descriptors).unwrap();
    db.create_cf("probe_extra", &Options::default()).unwrap();
    db.create_cf("probe_empty", &Options::default()).unwrap();
    let extra = db.cf_handle("probe_extra").unwrap();
    db.put_cf(&extra, b"wal-only", b"preserve").unwrap();
    db.flush_wal(true).unwrap();
    drop(db);
    let wal_before = probe_wal_files(&database.path);
    assert!(!wal_before.is_empty());
    let db = open_existing_database(&database.path, true).unwrap();
    assert!(
        db.live_files()
            .unwrap()
            .iter()
            .all(|file| file.column_family_name != "probe_extra")
    );
    drop(db);
    let before = probe_all_columns(&database.path);
    assert!(
        before
            .iter()
            .any(|(name, rows)| name == "probe_empty" && rows.is_empty())
    );
    assert!(before.iter().any(|(name, rows)| name == "probe_extra"
        && rows == &vec![(b"wal-only".to_vec(), b"preserve".to_vec())]));
    let mut probe =
        ConcreteExecutionProbe::open_read_only(&database.path, committed, committed).unwrap();
    probe
        .prepare_observer_phase(ConcreteObserverPhaseDelta {
            accounts: vec![ConcreteAccountMutation::Upsert {
                address,
                record: account(8, 20, None, None, 0),
            }],
            ..Default::default()
        })
        .unwrap();
    assert_eq!(probe_all_columns(&database.path), before);
    assert_eq!(probe_wal_files(&database.path), wal_before);
    assert!(
        probe
            .prepare_observer_phase(ConcreteObserverPhaseDelta {
                storage: vec![ConcreteStorageMutation {
                    address,
                    key: ConcreteStorageKey([1; 32]),
                    value: Some(vec![])
                }],
                ..Default::default()
            })
            .is_err()
    );
    assert!(matches!(
        probe
            .current_view()
            .unwrap()
            .storage(address, ConcreteStorageKey([2; 32])),
        Err(ConcreteReadError::HistoryUnavailable(_))
    ));
    assert_eq!(probe_all_columns(&database.path), before);
    assert_eq!(probe_wal_files(&database.path), wal_before);
    drop(probe);
    let reader = ConcreteStateReader::open_read_only(&database.path, committed).unwrap();
    assert_eq!(
        ConcreteStateRead::account(&reader, address).unwrap(),
        ConcreteRead::Present(committed_account)
    );
    drop(reader);
    let mut fresh =
        ConcreteExecutionProbe::open_read_only(&database.path, committed, committed).unwrap();
    fresh
        .prepare_observer_phase(ConcreteObserverPhaseDelta::default())
        .unwrap();
    assert_eq!(
        fresh.current_view().unwrap().identity().state_root,
        committed.state_root
    );
    drop(fresh);
    assert_eq!(probe_all_columns(&database.path), before);
    assert_eq!(probe_wal_files(&database.path), wal_before);
}

type ProbeColumnRows = Vec<(String, Vec<(Vec<u8>, Vec<u8>)>)>;

fn probe_all_columns(path: &Path) -> ProbeColumnRows {
    let mut columns = DB::list_cf(&Options::default(), path).unwrap();
    columns.sort();
    let db = open_existing_database(path, true).unwrap();
    columns
        .into_iter()
        .map(|name| {
            let cf = db.cf_handle(&name).unwrap();
            let rows = db
                .iterator_cf(&cf, IteratorMode::Start)
                .map(|row| {
                    let (key, value) = row.unwrap();
                    (key.to_vec(), value.to_vec())
                })
                .collect();
            (name, rows)
        })
        .collect()
}

fn probe_wal_files(path: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    std::fs::read_dir(path)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "log"))
        .map(|path| {
            (
                path.file_name().unwrap().into(),
                std::fs::read(path).unwrap(),
            )
        })
        .collect()
}

#[test]
fn borrowed_probe_private_constructor_checks_owner_identity_and_sequence() {
    let database = TestDb::new();
    let (_, committed, _) = seed_two_periods(&database, [0x98; 20]);
    let mut writer = ConcreteStateWriter::open(&database.path, committed).unwrap();
    assert!(BorrowedConcreteExecutionProbe::from_owner(&writer).is_ok());
    writer.persisted_sequence.set(Some(1));
    assert!(BorrowedConcreteExecutionProbe::from_owner(&writer).is_err());
    writer.persisted_sequence.set(None);
    writer.prior.period = 0.into();
    assert!(BorrowedConcreteExecutionProbe::from_owner(&writer).is_err());
    writer.prior = committed;
    writer.durable_prior.state_root = [0; 32];
    writer.prior = writer.durable_prior;
    assert!(BorrowedConcreteExecutionProbe::from_owner(&writer).is_err());
    writer.prior = ConcreteStateIdentity {
        period: u64::MAX.into(),
        state_root: committed.state_root,
    };
    writer.durable_prior = writer.prior;
    writer
        .db
        .put(DESCRIPTOR_KEY, encode_descriptor(writer.prior))
        .unwrap();
    assert!(BorrowedConcreteExecutionProbe::from_owner(&writer).is_err());
}
