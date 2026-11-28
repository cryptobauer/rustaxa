use super::*;

#[test]
fn historical_read_only_preparation_reproduces_retained_next_root() {
    let database = TestDb::new();
    let address = [0x41; 20];
    let (first, second, second_account) = seed_two_periods(&database, address);

    let historical =
        HistoricalConcretePreparation::open_read_only(&database.path, second, first).unwrap();
    assert_eq!(historical.committed_identity(), second);
    assert_eq!(historical.historical_identity(), first);
    let summary = historical
        .prepare(
            second.period,
            ConcreteStateMutationBatch {
                accounts: vec![ConcreteAccountMutation::Upsert {
                    address,
                    record: second_account.clone(),
                }],
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(summary.next_identity(), second);
    assert!(summary.row_count() > 0);
    assert_eq!(summary.changed_accounts().len(), 1);
    assert_eq!(summary.changed_accounts()[0].address(), address);
    assert_eq!(
        summary.changed_accounts()[0].value(),
        &ConcreteRead::Present(second_account)
    );
    let inaccessible_prepared = historical
        .writer
        .prepare(second.period, ConcreteStateMutationBatch::default())
        .unwrap();
    assert!(
        historical
            .writer
            .persist_contents(&inaccessible_prepared)
            .is_err()
    );
    drop(historical);

    let reader = ConcreteStateReader::open_read_only(&database.path, second).unwrap();
    assert_eq!(ConcreteStateRead::identity(&reader), second);
}

#[test]
fn historical_open_rejects_identity_mismatch_and_future_base() {
    let database = TestDb::new();
    let address = [0x42; 20];
    let (first, second, _) = seed_two_periods(&database, address);
    let wrong_current = ConcreteStateIdentity {
        period: second.period,
        state_root: [0x77; 32],
    };
    assert!(matches!(
        HistoricalConcretePreparation::open_read_only(&database.path, wrong_current, first),
        Err(ConcreteReadError::IdentityMismatch { .. })
    ));
    let wrong_same_period_base = ConcreteStateIdentity {
        period: second.period,
        state_root: [0x88; 32],
    };
    assert!(matches!(
        HistoricalConcretePreparation::open_read_only(
            &database.path,
            second,
            wrong_same_period_base
        ),
        Err(ConcreteReadError::IdentityMismatch { .. })
    ));
    let future = ConcreteStateIdentity {
        period: second.period.checked_next().unwrap(),
        state_root: [0x99; 32],
    };
    assert!(matches!(
        HistoricalConcretePreparation::open_read_only(&database.path, second, future),
        Err(ConcreteReadError::FuturePeriod { .. })
    ));
}

#[test]
fn historical_open_rejects_missing_and_corrupt_root_even_for_noop() {
    let database = TestDb::new();
    let genesis = ConcreteStateIdentity {
        period: FinalChainBlockNumber::GENESIS,
        state_root: empty_trie_root(),
    };
    let missing = ConcreteStateIdentity {
        period: FinalChainBlockNumber::GENESIS,
        state_root: [0x55; 32],
    };
    assert!(matches!(
        HistoricalConcretePreparation::open_read_only(&database.path, genesis, missing),
        Err(ConcreteReadError::IdentityMismatch { .. })
    ));

    let address = [0x43; 20];
    let (first, second, _) = seed_two_periods(&database, address);
    let missing = ConcreteStateIdentity {
        period: first.period,
        state_root: [0x55; 32],
    };
    assert!(matches!(
        HistoricalConcretePreparation::open_read_only(&database.path, second, missing),
        Err(ConcreteReadError::HistoryUnavailable(identity)) if identity == missing
    ));

    let corrupt = ConcreteStateIdentity {
        period: first.period,
        state_root: [0x66; 32],
    };
    let mut options = Options::default();
    options.create_if_missing(false);
    options.create_missing_column_families(false);
    let columns = DB::list_cf(&options, &database.path).unwrap();
    let descriptors = columns
        .iter()
        .map(|name| ColumnFamilyDescriptor::new(name, Options::default()));
    let db = DB::open_cf_descriptors(&options, &database.path, descriptors).unwrap();
    let nodes = db.cf_handle("2").unwrap();
    db.put_cf(&nodes, corrupt.state_root, [1, 2, 3]).unwrap();
    drop(db);
    assert!(matches!(
        HistoricalConcretePreparation::open_read_only(&database.path, second, corrupt),
        Err(ConcreteReadError::Corrupt(_))
    ));
}
