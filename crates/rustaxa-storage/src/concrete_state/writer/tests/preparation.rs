use super::*;

#[test]
fn keeps_distinct_ordinary_and_native_raw_logical_keys() {
    let database = TestDb::new();
    let genesis = ConcreteStateIdentity {
        period: FinalChainBlockNumber::GENESIS,
        state_root: empty_trie_root(),
    };
    let address = [0x42; 20];
    let ordinary = ConcreteStorageKey([0; 32]);
    let native_raw = ConcreteStorageKey([0x77; 32]);
    let writer = ConcreteStateWriter::open(&database.path, genesis).unwrap();
    let prepared = writer
        .prepare(
            FinalChainBlockNumber::new(1),
            ConcreteStateMutationBatch {
                accounts: vec![ConcreteAccountMutation::Upsert {
                    address,
                    record: account(0, 0, None, None, 0),
                }],
                storage: vec![
                    ConcreteStorageMutation {
                        address,
                        key: ordinary,
                        value: Some(vec![0x01]),
                    },
                    ConcreteStorageMutation {
                        address,
                        key: native_raw,
                        value: Some(vec![0, 0x02]),
                    },
                ],
                code: Vec::new(),
            },
        )
        .unwrap();
    writer.persist_contents(&prepared).unwrap();
    writer
        .publish_descriptor_for_reopen_test(&prepared)
        .unwrap();
    let identity = prepared.next_identity();
    drop(writer);

    let reader = ConcreteStateReader::open_read_only(&database.path, identity).unwrap();
    assert_eq!(
        reader.storage(address, ordinary).unwrap(),
        ConcreteRead::Present(vec![0x01])
    );
    assert_eq!(
        reader.storage(address, native_raw).unwrap(),
        ConcreteRead::Present(vec![0, 0x02])
    );
}

#[test]
fn rejects_duplicate_and_stale_preparations_without_publishing() {
    let database = TestDb::new();
    let genesis = ConcreteStateIdentity {
        period: FinalChainBlockNumber::GENESIS,
        state_root: empty_trie_root(),
    };
    let writer = ConcreteStateWriter::open(&database.path, genesis).unwrap();
    let duplicate = ConcreteStateMutationBatch {
        accounts: vec![
            ConcreteAccountMutation::Delete { address: [1; 20] },
            ConcreteAccountMutation::Delete { address: [1; 20] },
        ],
        ..Default::default()
    };
    assert!(
        writer
            .prepare(FinalChainBlockNumber::new(1), duplicate)
            .is_err()
    );

    let prepared = writer
        .prepare(
            FinalChainBlockNumber::new(1),
            ConcreteStateMutationBatch::default(),
        )
        .unwrap();
    let newer = writer
        .prepare(
            FinalChainBlockNumber::new(1),
            ConcreteStateMutationBatch::default(),
        )
        .unwrap();
    assert!(writer.prepared_account(&prepared, [0; 20]).is_err());
    assert!(writer.persist_contents(&prepared).is_err());
    writer.persist_contents(&newer).unwrap();
    assert!(writer.persist_contents(&newer).is_err());
    assert!(
        writer
            .prepare(
                FinalChainBlockNumber::new(1),
                ConcreteStateMutationBatch::default(),
            )
            .is_err()
    );
    assert_eq!(current_identity(&writer.db).unwrap(), genesis);
}

#[test]
fn missing_delete_does_not_invent_a_version_tombstone() {
    let database = TestDb::new();
    let genesis = ConcreteStateIdentity {
        period: FinalChainBlockNumber::GENESIS,
        state_root: empty_trie_root(),
    };
    let writer = ConcreteStateWriter::open(&database.path, genesis).unwrap();
    let prepared = writer
        .prepare(
            FinalChainBlockNumber::new(1),
            ConcreteStateMutationBatch {
                accounts: vec![ConcreteAccountMutation::Delete { address: [9; 20] }],
                storage: vec![ConcreteStorageMutation {
                    address: [8; 20],
                    key: ConcreteStorageKey([7; 32]),
                    value: None,
                }],
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(prepared.next_identity(), genesis_with_period(1));
    assert_eq!(prepared.row_count(), 0);
    writer.persist_contents(&prepared).unwrap();
    assert_eq!(current_identity(&writer.db).unwrap(), genesis);
}

#[test]
fn prior_storage_proof_keeps_prepared_state_and_failures_separate() {
    let database = TestDb::new();
    let genesis = ConcreteStateIdentity {
        period: FinalChainBlockNumber::GENESIS,
        state_root: empty_trie_root(),
    };
    let address = [0x41; 20];
    let member = ConcreteStorageKey([1; 32]);
    let missing = ConcreteStorageKey([2; 32]);
    let writer = ConcreteStateWriter::open(&database.path, genesis).unwrap();
    let first = writer
        .prepare(
            1.into(),
            ConcreteStateMutationBatch {
                accounts: vec![ConcreteAccountMutation::Upsert {
                    address,
                    record: account(0, 100, None, None, 0),
                }],
                storage: vec![ConcreteStorageMutation {
                    address,
                    key: member,
                    value: Some(vec![1]),
                }],
                ..Default::default()
            },
        )
        .unwrap();
    writer.persist_contents(&first).unwrap();
    writer.publish_descriptor_for_reopen_test(&first).unwrap();
    let prior = first.next_identity();
    drop(writer);
    let writer = ConcreteStateWriter::open(&database.path, prior).unwrap();
    let pending = writer
        .prepare(
            2.into(),
            ConcreteStateMutationBatch {
                storage: vec![ConcreteStorageMutation {
                    address,
                    key: missing,
                    value: Some(vec![2]),
                }],
                ..Default::default()
            },
        )
        .unwrap();
    let sequence = writer.sequence.get();
    let persisted_sequence = writer.persisted_sequence.get();
    let snapshot = |writer: &ConcreteStateWriter| {
        REQUIRED_COLUMNS
            .iter()
            .map(|column| {
                let cf = writer.db.cf_handle(column).unwrap();
                writer
                    .db
                    .iterator_cf(&cf, IteratorMode::Start)
                    .map(|row| {
                        let (key, value) = row.unwrap();
                        (key.to_vec(), value.to_vec())
                    })
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>()
    };
    let before = snapshot(&writer);
    assert_eq!(
        writer.storage(address, member).unwrap(),
        ConcreteRead::Present(vec![1])
    );
    assert_eq!(
        writer.verify_prior_storage_path(address, member).unwrap(),
        ConcreteStoragePath::Member(vec![1])
    );
    assert_eq!(
        writer.storage(address, missing),
        Err(ConcreteReadError::HistoryUnavailable(prior))
    );
    assert_eq!(
        writer.verify_prior_storage_path(address, missing).unwrap(),
        ConcreteStoragePath::NonMember
    );
    assert_eq!(
        writer
            .verify_prior_storage_path([0x42; 20], missing)
            .unwrap(),
        ConcreteStoragePath::NonMember
    );
    let prepared_view = writer.prepared_view(&pending).unwrap();
    assert_eq!(
        rustaxa_types::concrete_state::execution::ConcreteExecutionRead::storage(
            &prepared_view,
            address,
            missing
        )
        .unwrap(),
        ConcreteRead::Present(vec![2])
    );
    assert_eq!(writer.sequence.get(), sequence);
    assert_eq!(writer.persisted_sequence.get(), persisted_sequence);
    assert_eq!(snapshot(&writer), before);
    assert_eq!(current_identity(&writer.db).unwrap(), prior);
    writer.persist_contents(&pending).unwrap();
    writer.publish_descriptor_for_reopen_test(&pending).unwrap();
    let next = pending.next_identity();
    drop(writer);
    let writer = ConcreteStateWriter::open(&database.path, next).unwrap();
    let deleted = writer
        .prepare(
            3.into(),
            ConcreteStateMutationBatch {
                storage: vec![ConcreteStorageMutation {
                    address,
                    key: member,
                    value: None,
                }],
                ..Default::default()
            },
        )
        .unwrap();
    writer.persist_contents(&deleted).unwrap();
    writer.publish_descriptor_for_reopen_test(&deleted).unwrap();
    let last = deleted.next_identity();
    drop(writer);
    let writer = ConcreteStateWriter::open(&database.path, last).unwrap();
    assert_eq!(
        writer.storage(address, member).unwrap(),
        ConcreteRead::Tombstone
    );
    assert_eq!(
        writer.verify_prior_storage_path(address, member).unwrap(),
        ConcreteStoragePath::NonMember
    );
    let ConcreteRead::Present(account) = writer.account(address).unwrap() else {
        panic!("account missing")
    };
    let view = ConcreteExecutionProbeView {
        imported: false,
        writer: &writer,
        prepared: None,
    };
    assert_eq!(
        rustaxa_types::concrete_state::execution::ConcreteExecutionRead::native_storage(
            &view, address, member
        )
        .unwrap(),
        ConcreteRead::Tombstone
    );
    let cf5 = writer.db.cf_handle("5").unwrap();
    let key = versioned_key(storage_version_prefix(address, missing), next.period);
    assert!(writer.db.get_cf(&cf5, key).unwrap().is_some());
    writer.db.delete_cf(&cf5, key).unwrap();
    assert_eq!(
        rustaxa_types::concrete_state::execution::ConcreteExecutionRead::native_storage(
            &view, address, missing
        ),
        Err(ConcreteReadError::HistoryUnavailable(last))
    );
    let storage_root = account.account.storage_root.unwrap();
    let cf4 = writer.db.cf_handle("4").unwrap();
    assert!(writer.db.get_cf(&cf4, storage_root).unwrap().is_some());
    writer.db.delete_cf(&cf4, storage_root).unwrap();
    assert_eq!(
        writer.verify_prior_storage_path(address, missing),
        Err(ConcreteReadError::HistoryUnavailable(last))
    );
    let cf2 = writer.db.cf_handle("2").unwrap();
    assert!(writer.db.get_cf(&cf2, last.state_root).unwrap().is_some());
    writer.db.delete_cf(&cf2, last.state_root).unwrap();
    assert_eq!(
        writer.verify_prior_storage_path(address, missing),
        Err(ConcreteReadError::HistoryUnavailable(last))
    );
}

#[test]
fn prepared_storage_proof_binds_overlay_and_rejects_stale_or_missing_nodes() {
    use rustaxa_types::concrete_state::execution::ConcreteExecutionRead;
    let database = TestDb::new();
    let genesis = ConcreteStateIdentity {
        period: FinalChainBlockNumber::GENESIS,
        state_root: empty_trie_root(),
    };
    let address = [0x41; 20];
    let member = ConcreteStorageKey([1; 32]);
    let added = ConcreteStorageKey([2; 32]);
    let unknown = ConcreteStorageKey([3; 32]);
    let writer = ConcreteStateWriter::open(&database.path, genesis).unwrap();
    let first = writer
        .prepare(
            1.into(),
            ConcreteStateMutationBatch {
                accounts: vec![ConcreteAccountMutation::Upsert {
                    address,
                    record: account(0, 100, None, None, 0),
                }],
                storage: vec![ConcreteStorageMutation {
                    address,
                    key: member,
                    value: Some(vec![1]),
                }],
                ..Default::default()
            },
        )
        .unwrap();
    writer.persist_contents(&first).unwrap();
    writer.publish_descriptor_for_reopen_test(&first).unwrap();
    let prior = first.next_identity();
    drop(writer);
    let writer = ConcreteStateWriter::open(&database.path, prior).unwrap();
    let mut pending = writer
        .prepare(
            2.into(),
            ConcreteStateMutationBatch {
                storage: vec![
                    ConcreteStorageMutation {
                        address,
                        key: member,
                        value: None,
                    },
                    ConcreteStorageMutation {
                        address,
                        key: added,
                        value: Some(vec![1]),
                    },
                ],
                ..Default::default()
            },
        )
        .unwrap();
    let snapshot = |writer: &ConcreteStateWriter| {
        REQUIRED_COLUMNS
            .iter()
            .map(|column| {
                let cf = writer.db.cf_handle(column).unwrap();
                writer
                    .db
                    .iterator_cf(&cf, IteratorMode::Start)
                    .map(|row| {
                        let (key, value) = row.unwrap();
                        (key.to_vec(), value.to_vec())
                    })
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>()
    };
    let before = snapshot(&writer);
    let rows_before = pending.rows.clone();
    let sequence = writer.sequence.get();
    let persisted = writer.persisted_sequence.get();
    let view = writer.prepared_view(&pending).unwrap();
    assert_eq!(
        view.verify_storage_path(address, unknown).unwrap(),
        ConcreteStoragePath::NonMember
    );
    assert_eq!(
        view.storage(address, unknown),
        Err(ConcreteReadError::HistoryUnavailable(pending.next))
    );
    assert_eq!(
        view.verify_storage_path(address, added).unwrap(),
        ConcreteStoragePath::Member(vec![1])
    );
    assert_eq!(
        view.storage(address, added).unwrap(),
        ConcreteRead::Present(vec![1])
    );
    assert_eq!(
        view.verify_storage_path(address, member).unwrap(),
        ConcreteStoragePath::NonMember
    );
    assert_eq!(
        view.storage(address, member).unwrap(),
        ConcreteRead::Tombstone
    );
    assert_eq!(
        writer.verify_prior_storage_path(address, added).unwrap(),
        ConcreteStoragePath::NonMember
    );
    assert_eq!(
        writer.verify_prior_storage_path(address, member).unwrap(),
        ConcreteStoragePath::Member(vec![1])
    );
    assert_eq!(snapshot(&writer), before);
    assert_eq!(pending.rows, rows_before);
    assert_eq!(writer.sequence.get(), sequence);
    assert_eq!(writer.persisted_sequence.get(), persisted);
    assert_eq!(current_identity(&writer.db).unwrap(), prior);
    let root = match writer.prepared_account(&pending, address).unwrap() {
        ConcreteRead::Present(record) => record.account.storage_root.unwrap(),
        _ => panic!("prepared account"),
    };
    let overlay = RowKey {
        column: "4",
        key: root.to_vec().into(),
    };
    assert!(
        writer
            .db
            .get_cf(&writer.db.cf_handle("4").unwrap(), root)
            .unwrap()
            .is_none()
    );
    let removed = pending
        .rows
        .remove(&overlay)
        .expect("prepared root dependency");
    assert!(
        writer
            .prepared_view(&pending)
            .unwrap()
            .verify_storage_path(address, unknown)
            .is_err()
    );
    pending.rows.insert(overlay, removed);
    assert_eq!(pending.rows, rows_before);
    let other_database = TestDb::new();
    let other = ConcreteStateWriter::open(&other_database.path, genesis).unwrap();
    assert!(other.prepared_view(&pending).is_err());
    let newer = writer
        .prepare(2.into(), ConcreteStateMutationBatch::default())
        .unwrap();
    assert!(writer.prepared_view(&pending).is_err());
    assert!(
        writer
            .verify_prepared_storage_path(&pending, [0x99; 20], unknown)
            .is_err()
    );
    let prior_root = match ConcreteStateRead::account(&writer, address).unwrap() {
        ConcreteRead::Present(record) => record.account.storage_root.unwrap(),
        _ => panic!("prior account"),
    };
    let cf4 = writer.db.cf_handle("4").unwrap();
    let saved = writer
        .db
        .get_cf(&cf4, prior_root)
        .unwrap()
        .expect("prior root dependency");
    writer.db.delete_cf(&cf4, prior_root).unwrap();
    assert!(
        writer
            .prepared_view(&newer)
            .unwrap()
            .verify_storage_path(address, unknown)
            .is_err()
    );
    writer.db.put_cf(&cf4, prior_root, saved).unwrap();
    assert_eq!(snapshot(&writer), before);
    assert_eq!(current_identity(&writer.db).unwrap(), prior);
}

#[cfg(feature = "synthetic-fixtures")]
#[test]
fn fixture_commit_rejects_unpublished_versions_after_reopen() {
    let database = TestDb::new();
    let prior = genesis_with_period(0);
    let next_period = prior.period.checked_next().unwrap();
    let mutations = |address| ConcreteStateMutationBatch {
        accounts: vec![ConcreteAccountMutation::Upsert {
            address,
            record: account(1, 2, None, None, 0),
        }],
        ..Default::default()
    };
    let writer = ConcreteStateWriter::open(&database.path, prior).unwrap();
    let staged = writer.prepare(next_period, mutations([1; 20])).unwrap();
    writer.persist_contents(&staged).unwrap();
    drop(writer);
    for address in [[1; 20], [2; 20]] {
        let writer = ConcreteStateWriter::open(&database.path, prior).unwrap();
        let retry = writer.prepare(next_period, mutations(address)).unwrap();
        assert!(matches!(
            writer.commit_reference_fixture(retry),
            Err(ConcreteReadError::Corrupt(message)) if message.contains("unpublished version rows")
        ));
    }
    let writer = ConcreteStateWriter::open(&database.path, prior).unwrap();
    for (row, value) in staged.rows {
        assert_eq!(writer.get(row.column, &row.key).unwrap(), Some(value));
    }
    assert_eq!(
        writer
            .get(
                "3",
                &versioned_key(account_version_prefix([2; 20]), next_period)
            )
            .unwrap(),
        None
    );
}

#[test]
fn account_nonmembership_checks_the_selected_history_row() {
    let database = TestDb::new();
    let prior = genesis_with_period(0);
    let address = [1; 20];
    let writer = ConcreteStateWriter::open(&database.path, prior).unwrap();
    assert_eq!(writer.account(address).unwrap(), ConcreteRead::Absent);
    let cf = writer.db.cf_handle("3").unwrap();
    let key = versioned_key(account_version_prefix(address), prior.period);
    writer.db.put_cf(&cf, key, []).unwrap();
    assert_eq!(writer.account(address).unwrap(), ConcreteRead::Tombstone);
    writer
        .db
        .put_cf(&cf, key, account(0, 1, None, None, 0).physical_rlp)
        .unwrap();
    assert!(
        matches!(writer.account(address), Err(ConcreteReadError::Corrupt(message))
        if message.contains("non-membership conflicts"))
    );
}

#[test]
fn root_replacement_checks_preserved_fields_and_expands_short_roots() {
    let mut record = decode_physical_account(&hex::decode("c780820001808080").unwrap()).unwrap();
    let bytes = record.physical_rlp.as_ptr();
    replace_storage_root(&mut record, None).unwrap();
    assert_eq!(record.physical_rlp.as_ptr(), bytes);
    record.account.code_size = 1;
    assert_eq!(
        replace_storage_root(&mut record, None),
        Err(corrupt(
            "account fields do not match preserved physical RLP"
        ))
    );
    let short = decode_physical_account(&hex::decode("c58080078080").unwrap()).unwrap();
    let root = short.account.storage_root;
    let mut expanded = short.clone();
    replace_storage_root(&mut expanded, root).unwrap();
    assert_eq!(expanded.account, short.account);
    assert_eq!(
        Rlp::new(&expanded.physical_rlp)
            .at(2)
            .unwrap()
            .data()
            .unwrap(),
        root.unwrap()
    );
}
