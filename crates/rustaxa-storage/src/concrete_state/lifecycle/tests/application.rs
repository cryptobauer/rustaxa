use super::*;

struct ApplicationPreparationFixture {
    state: Option<crate::application_control::ApplicationConcreteState>,
    db: Option<Arc<DB>>,
    owner: Arc<crate::application_control::ApplicationOwner>,
    concrete_path: TestPath,
    _primary_path: TestPath,
    before: ConcreteLifecycleObservation,
}

impl ApplicationPreparationFixture {
    fn new() -> Self {
        let primary_path = TestPath::new();
        let mut config = crate::Config::new(primary_path.0.clone());
        config.db_write_buffer_size = 2 * 1024 * 1024;
        config.max_total_wal_size = 32 * 1024 * 1024;
        config.max_open_files = 32;
        let primary = Arc::new(crate::Storage::new(config).unwrap());
        let owner = Arc::new(primary.claim_application_owner().unwrap());
        let concrete_path = TestPath::new();
        let lifecycle = ConcreteStateLifecycle::create_fresh_exclusive(
            &concrete_path.0,
            [0xc1; 32],
            ConcreteStateMutationBatch::default(),
            Vec::new(),
        )
        .unwrap();
        let before = lifecycle.observation().unwrap();
        let db = Arc::clone(&lifecycle.writer.db);
        let state = crate::application_control::ApplicationConcreteState::new(
            Arc::clone(&owner),
            lifecycle,
        )
        .unwrap();
        Self {
            state: Some(state),
            db: Some(db),
            owner,
            concrete_path,
            _primary_path: primary_path,
            before,
        }
    }

    fn state(&self) -> &crate::application_control::ApplicationConcreteState {
        self.state.as_ref().unwrap()
    }

    fn rows(&self) -> Vec<(String, Vec<(Vec<u8>, Vec<u8>)>)> {
        let db = self.db.as_ref().unwrap();
        let mut names = DB::list_cf(&Options::default(), &self.concrete_path.0).unwrap();
        names.sort();
        names
            .into_iter()
            .map(|name| {
                let cf = db.cf_handle(&name).unwrap();
                let rows = db
                    .iterator_cf(&cf, rocksdb::IteratorMode::Start)
                    .map(|row| {
                        let (key, value) = row.unwrap();
                        (key.to_vec(), value.to_vec())
                    })
                    .collect();
                (name, rows)
            })
            .collect()
    }

    fn wal(&self) -> BTreeMap<std::ffi::OsString, Vec<u8>> {
        std::fs::read_dir(&self.concrete_path.0)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|extension| extension == "log"))
            .map(|path| {
                (
                    path.file_name().unwrap().to_owned(),
                    std::fs::read(path).unwrap(),
                )
            })
            .collect()
    }
}

#[test]
fn application_concrete_preparation_seal_drop_and_reopen_preserve_rows() {
    let mut fixture = ApplicationPreparationFixture::new();
    let rows = fixture.rows();
    assert!(rows.iter().any(|(_, values)| values.is_empty()));
    let wal = fixture.wal();
    let read = fixture.owner.try_read(std::time::Duration::ZERO).unwrap();
    let (_, marker) = marker(&fixture.before, 0xc2);
    let prepared = fixture
        .state()
        .with_preparation(
            &read,
            &fixture.before,
            1.into(),
            fixture.before.committed,
            |mut builder, readers| {
                assert!(matches!(
                    readers.account_at(fixture.before.committed, address(7))?,
                    ConcreteRead::Absent
                ));
                builder.apply_phase(ConcreteObserverPhaseDelta {
                    accounts: vec![ConcreteAccountMutation::Upsert {
                        address: address(7),
                        record: account(1, 9),
                    }],
                    ..Default::default()
                })?;
                Ok(builder.seal(&marker)?)
            },
        )
        .unwrap();
    assert_eq!(prepared.next_identity().period.as_u64(), 1);
    assert_ne!(
        prepared.next_identity().state_root,
        fixture.before.committed.state_root
    );
    drop(prepared);
    assert_eq!(fixture.state().observation(&read).unwrap(), fixture.before);
    assert_eq!(fixture.rows(), rows);
    assert_eq!(fixture.wal(), wal);
    drop(read);
    drop(fixture.state.take());
    drop(fixture.db.take());
    let reopened = ConcreteStateLifecycle::open(
        &fixture.concrete_path.0,
        [0xc1; 32],
        fixture.before.committed,
    )
    .unwrap();
    assert_eq!(reopened.observation().unwrap(), fixture.before);
    assert_eq!(transition_test_rows(&reopened), rows);
}

#[test]
fn application_concrete_preparation_failure_allows_fresh_sequence() {
    let fixture = ApplicationPreparationFixture::new();
    let rows = fixture.rows();
    let wal = fixture.wal();
    let read = fixture.owner.try_read(std::time::Duration::ZERO).unwrap();
    let failed_sequence = std::cell::Cell::new(None);
    let failed: anyhow::Result<()> = fixture.state().with_preparation(
        &read,
        &fixture.before,
        1.into(),
        fixture.before.committed,
        |mut builder, _| {
            let output = builder.apply_phase(ConcreteObserverPhaseDelta::default())?;
            failed_sequence.set(Some(output.sequence));
            anyhow::bail!("controlled preparation failure")
        },
    );
    assert!(
        failed
            .unwrap_err()
            .to_string()
            .contains("controlled preparation failure")
    );
    let fresh = fixture
        .state()
        .with_preparation(
            &read,
            &fixture.before,
            1.into(),
            fixture.before.committed,
            |mut builder, _| {
                let output = builder.apply_phase(ConcreteObserverPhaseDelta::default())?;
                Ok(output.sequence)
            },
        )
        .unwrap();
    assert_eq!(Some(fresh), failed_sequence.get());
    assert_eq!(fixture.rows(), rows);
    assert_eq!(fixture.wal(), wal);
    assert_eq!(fixture.state().observation(&read).unwrap(), fixture.before);
}

#[test]
fn application_concrete_preparation_rejects_foreign_or_changed_sources() {
    let fixture = ApplicationPreparationFixture::new();
    let foreign = ApplicationPreparationFixture::new();
    let read = fixture.owner.try_read(std::time::Duration::ZERO).unwrap();
    let other = foreign.owner.try_read(std::time::Duration::ZERO).unwrap();
    assert_eq!(read.generation(), other.generation());
    let mut wrong_generation = fixture.before.clone();
    wrong_generation.generation += 1;
    let wrong_root = ConcreteStateIdentity {
        period: fixture.before.committed.period,
        state_root: [0xe3; 32],
    };
    let calls = std::cell::Cell::new(0);
    for (scope, expected, period, delayed) in [
        (&other, &fixture.before, 1, fixture.before.committed),
        (&read, &wrong_generation, 1, fixture.before.committed),
        (&read, &fixture.before, 2, fixture.before.committed),
        (&read, &fixture.before, 1, wrong_root),
    ] {
        let result =
            fixture
                .state()
                .with_preparation(scope, expected, period.into(), delayed, |_, _| {
                    calls.set(calls.get() + 1);
                    Ok(())
                });
        assert!(result.is_err());
    }
    assert_eq!(calls.get(), 0);
    assert_eq!(fixture.state().observation(&read).unwrap(), fixture.before);
}
