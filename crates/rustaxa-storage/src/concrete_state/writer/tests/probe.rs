use super::*;

#[test]
fn probe_ordered_phases_read_prefix_account_code_and_raw_storage() {
    use rustaxa_types::concrete_state::execution::ConcreteExecutionRead;
    let database = TestDb::new();
    let address = [0x61; 20];
    let (first, committed, _) = seed_two_periods(&database, address);
    let mut probe =
        ConcreteExecutionProbe::open_read_only(&database.path, committed, first).unwrap();
    assert_eq!(probe.committed_identity(), committed);
    assert_eq!(probe.historical_identity(), first);
    let prior = probe.current_view().unwrap();
    assert_eq!(prior.identity(), first);
    assert_eq!(
        prior.account(address).unwrap(),
        ConcreteRead::Present(account(0, 100, None, None, 0))
    );
    assert_eq!(prior.account([0; 20]).unwrap(), ConcreteRead::Absent);
    assert!(
        matches!(prior.code([0x55; 32]), Err(ConcreteReadError::HistoryUnavailable(id)) if id == first)
    );
    let key = ConcreteStorageKey([1; 32]);
    let code = vec![0x60, 1, 0];
    let code_hash = keccak256(&code);
    probe
        .prepare_observer_phase(ConcreteObserverPhaseDelta {
            accounts: vec![ConcreteAccountMutation::Upsert {
                address,
                record: account(2, 70, None, Some(code_hash), code.len() as u64),
            }],
            storage: vec![
                ConcreteStorageMutation {
                    address,
                    key,
                    value: Some(vec![1]),
                },
                ConcreteStorageMutation {
                    address,
                    key,
                    value: Some(vec![2]),
                },
            ],
            code: vec![ConcreteCodeInsertion {
                code_hash,
                code: code.clone(),
            }],
        })
        .unwrap();
    let prefix = probe.current_view().unwrap();
    let prefix_identity = prefix.identity();
    assert_eq!(prefix_identity.period, committed.period);
    assert_eq!(
        prefix.storage(address, key).unwrap(),
        ConcreteRead::Present(vec![2])
    );
    assert_eq!(
        prefix.verify_storage_path(address, key).unwrap(),
        ConcreteStoragePath::Member(vec![2])
    );
    assert_eq!(
        prefix.code(code_hash).unwrap(),
        ConcreteRead::Present(code.clone())
    );
    let ConcreteRead::Present(prefix_account) = prefix.account(address).unwrap() else {
        panic!("missing prefix account")
    };
    assert_eq!(prefix_account.account.nonce, FinalChainNonce::from_u64(2));
    assert_eq!(prefix_account.account.code_hash, Some(code_hash));
    probe
        .prepare_observer_phase(ConcreteObserverPhaseDelta {
            accounts: vec![ConcreteAccountMutation::Upsert {
                address,
                record: account(3, 60, None, Some(code_hash), code.len() as u64),
            }],
            storage: vec![
                ConcreteStorageMutation {
                    address,
                    key,
                    value: None,
                },
                ConcreteStorageMutation {
                    address,
                    key,
                    value: Some(vec![3]),
                },
            ],
            ..Default::default()
        })
        .unwrap();
    let view = probe.current_view().unwrap();
    assert_ne!(view.identity().state_root, prefix_identity.state_root);
    assert_eq!(view.code(code_hash).unwrap(), ConcreteRead::Present(code));
    assert_eq!(
        view.storage(address, key).unwrap(),
        ConcreteRead::Present(vec![3])
    );
    assert_eq!(
        view.verify_storage_path(address, key).unwrap(),
        ConcreteStoragePath::Member(vec![3])
    );
}

#[test]
fn probe_deleted_account_keeps_raw_history_without_inferred_absence() {
    use rustaxa_types::concrete_state::execution::ConcreteExecutionRead;
    let database = TestDb::new();
    let address = [0x62; 20];
    let (_, committed, _) = seed_two_periods(&database, address);
    let mut probe =
        ConcreteExecutionProbe::open_read_only(&database.path, committed, committed).unwrap();
    let key = ConcreteStorageKey([1; 32]);
    let missing = ConcreteStorageKey([2; 32]);
    assert_eq!(
        probe
            .current_view()
            .unwrap()
            .verify_storage_path(address, missing)
            .unwrap(),
        ConcreteStoragePath::NonMember
    );
    assert!(
        matches!(probe.current_view().unwrap().storage(address, missing), Err(ConcreteReadError::HistoryUnavailable(id)) if id == committed)
    );
    assert_eq!(
        probe
            .current_view()
            .unwrap()
            .ordinary_storage(address, missing)
            .unwrap(),
        ConcreteRead::Absent
    );
    assert_eq!(
        probe
            .current_view()
            .unwrap()
            .native_storage(address, missing)
            .unwrap(),
        ConcreteRead::Absent
    );
    probe
        .prepare_observer_phase(ConcreteObserverPhaseDelta {
            storage: vec![ConcreteStorageMutation {
                address,
                key,
                value: Some(vec![9]),
            }],
            ..Default::default()
        })
        .unwrap();
    probe
        .prepare_observer_phase(ConcreteObserverPhaseDelta {
            accounts: vec![ConcreteAccountMutation::Delete { address }],
            ..Default::default()
        })
        .unwrap();
    let view = probe.current_view().unwrap();
    assert_eq!(view.account(address).unwrap(), ConcreteRead::Tombstone);
    assert_eq!(
        view.storage(address, key).unwrap(),
        ConcreteRead::Present(vec![9])
    );
    assert_eq!(
        view.verify_storage_path(address, key).unwrap(),
        ConcreteStoragePath::NonMember
    );
    assert!(
        matches!(view.storage(address, missing), Err(ConcreteReadError::HistoryUnavailable(id)) if id == view.identity())
    );
    assert_eq!(
        view.ordinary_storage(address, missing).unwrap(),
        ConcreteRead::Absent
    );
    assert_eq!(
        view.native_storage(address, key).unwrap(),
        ConcreteRead::Present(vec![9])
    );
    assert_eq!(
        view.native_storage(address, missing).unwrap(),
        ConcreteRead::Absent
    );
}

#[test]
fn probe_failed_phase_preserves_prior_view() {
    use rustaxa_types::concrete_state::execution::ConcreteExecutionRead;
    let database = TestDb::new();
    let address = [0x63; 20];
    let (_, committed, _) = seed_two_periods(&database, address);
    let mut probe =
        ConcreteExecutionProbe::open_read_only(&database.path, committed, committed).unwrap();
    let key = ConcreteStorageKey([1; 32]);
    let code = vec![0x60, 2, 0];
    let code_hash = keccak256(&code);
    probe
        .prepare_observer_phase(ConcreteObserverPhaseDelta {
            storage: vec![ConcreteStorageMutation {
                address,
                key,
                value: Some(vec![7]),
            }],
            code: vec![ConcreteCodeInsertion {
                code_hash,
                code: code.clone(),
            }],
            ..Default::default()
        })
        .unwrap();
    let identity = probe.current_view().unwrap().identity();
    let record = probe.current_view().unwrap().account(address).unwrap();
    assert!(
        probe
            .prepare_observer_phase(ConcreteObserverPhaseDelta {
                storage: vec![ConcreteStorageMutation {
                    address,
                    key,
                    value: Some(vec![])
                }],
                ..Default::default()
            })
            .is_err()
    );
    assert!(
        probe
            .prepare_observer_phase(ConcreteObserverPhaseDelta {
                accounts: vec![
                    ConcreteAccountMutation::Delete { address },
                    ConcreteAccountMutation::Delete { address }
                ],
                ..Default::default()
            })
            .is_err()
    );
    let view = probe.current_view().unwrap();
    assert_eq!(view.identity(), identity);
    assert_eq!(view.account(address).unwrap(), record);
    assert_eq!(
        view.storage(address, key).unwrap(),
        ConcreteRead::Present(vec![7])
    );
    assert_eq!(view.code(code_hash).unwrap(), ConcreteRead::Present(code));
    probe
        .prepare_observer_phase(ConcreteObserverPhaseDelta::default())
        .unwrap();
    assert_eq!(probe.current_view().unwrap().identity(), identity);
}

#[test]
fn probe_open_exact_and_historical_errors() {
    let database = TestDb::new();
    let (first, committed, _) = seed_two_periods(&database, [0x64; 20]);
    let wrong = ConcreteStateIdentity {
        state_root: [0x77; 32],
        ..committed
    };
    assert!(matches!(
        ConcreteExecutionProbe::open_read_only(&database.path, wrong, first),
        Err(ConcreteReadError::IdentityMismatch { .. })
    ));
    assert!(matches!(
        ConcreteExecutionProbe::open_read_only(&database.path, committed, wrong),
        Err(ConcreteReadError::IdentityMismatch { .. })
    ));
    let future = ConcreteStateIdentity {
        period: committed.period.checked_next().unwrap(),
        ..committed
    };
    assert!(matches!(
        ConcreteExecutionProbe::open_read_only(&database.path, committed, future),
        Err(ConcreteReadError::FuturePeriod { .. })
    ));
    let missing = ConcreteStateIdentity {
        state_root: [0x55; 32],
        ..first
    };
    assert!(
        matches!(ConcreteExecutionProbe::open_read_only(&database.path, committed, missing), Err(ConcreteReadError::HistoryUnavailable(id)) if id == missing)
    );
    let corrupt_root = ConcreteStateIdentity {
        state_root: [0x66; 32],
        ..first
    };
    let db = open_existing_database(&database.path, false).unwrap();
    db.put_cf(
        &db.cf_handle("2").unwrap(),
        corrupt_root.state_root,
        [1, 2, 3],
    )
    .unwrap();
    drop(db);
    assert!(matches!(
        ConcreteExecutionProbe::open_read_only(&database.path, committed, corrupt_root),
        Err(ConcreteReadError::Corrupt(_))
    ));
    let overflow = ConcreteStateIdentity {
        period: FinalChainBlockNumber::new(u64::MAX),
        ..committed
    };
    assert!(matches!(
        ConcreteExecutionProbe::open_read_only(&database.path, overflow, overflow),
        Err(ConcreteReadError::Corrupt(_))
    ));
}

#[test]
fn prior_account_reuse_stops_after_a_write_even_when_the_descriptor_is_unchanged() {
    let source = TestDb::new();
    let address = [7; 20];
    let (_, identity, _) = seed_two_periods(&source, address);
    let writer = ConcreteStateWriter::open(&source.path, identity).unwrap();
    let cache = version_probe::TransitionVersions::new(&writer);
    let rows = cache.accounts(&writer).unwrap();
    let prefix = account_version_prefix(address);
    rows.remember(prefix, &[]);
    assert_eq!(rows.get(&prefix), Some(Vec::new()));
    rows.remember([8; 32], &[5; 65]);
    assert_eq!(rows.get(&[8; 32]), None);
    let values = writer.db.cf_handle("3").unwrap();
    let key = versioned_key(prefix, identity.period);
    let old = writer.db.get_cf(&values, key).unwrap().unwrap();
    writer.db.put_cf(&values, key, [0xff]).unwrap();
    assert!(cache.accounts(&writer).is_none());
    writer.db.put_cf(&values, key, &old).unwrap();
    assert!(cache.accounts(&writer).is_none());
    assert_eq!(current_identity(&writer.db).unwrap(), identity);
}

#[test]
fn prepared_tombstone_overrides_a_warm_durable_account() {
    let source = TestDb::new();
    let address = [7; 20];
    let (_, identity, record) = seed_two_periods(&source, address);
    let mut writer = ConcreteStateWriter::open(&source.path, identity).unwrap();
    writer.transition_versions = Some(Box::new(version_probe::TransitionVersions::new(&writer)));
    let probe = writer
        .transition_versions
        .as_ref()
        .unwrap()
        .accounts(&writer)
        .unwrap();
    let prefix = account_version_prefix(address);
    assert_eq!(probe.get(&prefix), None);
    let store = PreparedTrieStore {
        durable_accounts: None,
        writer: &writer,
        prepared: None,
        phase_rows: None,
        identity,
        node_column: "2",
        value_column: "3",
        address: None,
    };
    let key = versioned_key(prefix, identity.period);
    assert_eq!(
        store.version_bytes(&key).unwrap().unwrap().as_ref(),
        record.physical_rlp.as_slice()
    );
    assert_eq!(probe.get(&prefix), Some(record.physical_rlp));
    let next = identity.period.checked_next().unwrap();
    let prepared = writer
        .prepare(
            next,
            ConcreteStateMutationBatch {
                accounts: vec![ConcreteAccountMutation::Delete { address }],
                ..Default::default()
            },
        )
        .unwrap();
    let overlay = PreparedTrieStore {
        identity: prepared.next_identity(),
        prepared: Some(&prepared),
        ..store
    };
    assert!(matches!(
        overlay.version_bytes(&versioned_key(prefix, next)),
        Ok(Some(std::borrow::Cow::Borrowed([])))
    ));
    assert_eq!(
        store.version_bytes(&key).unwrap().unwrap().as_ref(),
        probe.get(&prefix).unwrap()
    );
}

#[test]
fn proof_borrows_current_nodes_in_phase_order() {
    let source = TestDb::new();
    let (_, identity, _) = seed_two_periods(&source, [7; 20]);
    let writer = ConcreteStateWriter::open(&source.path, identity).unwrap();
    let hash = identity.state_root;
    let key = RowKey {
        column: "2",
        key: hash.to_vec().into(),
    };
    let mut prepared = writer
        .prepare(
            identity.period.checked_next().unwrap(),
            ConcreteStateMutationBatch::default(),
        )
        .unwrap();
    prepared.rows.insert(key.clone(), vec![3, 4]);
    let rows = BTreeMap::from([(key, vec![1, 2])]);
    let store = PreparedTrieStore {
        durable_accounts: None,
        writer: &writer,
        prepared: None,
        phase_rows: Some(&rows),
        identity,
        node_column: "2",
        value_column: "3",
        address: None,
    };
    assert!(matches!(
        store.node_bytes("2", &hash),
        Ok(Some(std::borrow::Cow::Borrowed([1, 2])))
    ));
    assert!(store.node_bytes("4", &hash).is_err());
    assert!(
        ProjectionBranches::default()
            .verify(&store, [0; 32])
            .is_err()
    );
    let both = PreparedTrieStore {
        prepared: Some(&prepared),
        identity: prepared.next_identity(),
        ..store
    };
    assert!(matches!(
        both.node_bytes("2", &hash),
        Ok(Some(std::borrow::Cow::Borrowed([1, 2])))
    ));
    let earlier = PreparedTrieStore {
        phase_rows: None,
        ..both
    };
    assert!(matches!(
        earlier.node_bytes("2", &hash),
        Ok(Some(std::borrow::Cow::Borrowed([3, 4])))
    ));
    let prior = PreparedTrieStore {
        phase_rows: None,
        ..store
    };
    assert!(matches!(
        prior.node_bytes("2", &hash),
        Ok(Some(std::borrow::Cow::Owned(_)))
    ));
}

#[test]
fn isolated_node_rows_preserve_conflicts_and_sealed_bytes() {
    let database = TestDb::new();
    let genesis = ConcreteStateIdentity {
        period: FinalChainBlockNumber::GENESIS,
        state_root: empty_trie_root(),
    };
    let writer = ConcreteStateWriter::open(&database.path, genesis).unwrap();
    let run = |activation| {
        let mut transition = writer.begin_isolated_transition().unwrap();
        let mut phases = Vec::new();
        for phase in 0..3 {
            if phase == activation {
                transition.enable_phase_proof_reuse();
            }
            let delta = ConcreteObserverPhaseDelta {
                accounts: (1..=16)
                    .map(|id| ConcreteAccountMutation::Upsert {
                        address: [id; 20],
                        record: account(1, 100 + phase, None, None, 0),
                    })
                    .collect(),
                ..Default::default()
            };
            let state = transition.apply_phase(&writer, delta).unwrap();
            phases.push((state.next_identity(), state.row_count()));
            if activation == 0 {
                let index = state.accounts.as_ref().unwrap();
                assert!(!state.rows.keys().any(|key| matches!(key.column, "2" | "3")));
                let (key, value) = index.nodes.iter().next().unwrap();
                let mut rows = BTreeMap::new();
                merge_prepared_row(Some(state), &mut rows, "2", key.clone(), value.clone())
                    .unwrap();
                let mut bad = value.clone();
                bad.push(0);
                assert!(merge_prepared_row(Some(state), &mut rows, "2", key.clone(), bad).is_err());
                assert!(rows.is_empty());
            }
        }
        let imported = writer
            .prepare_transition_import(transition.seal().unwrap())
            .unwrap();
        assert!(imported.accounts.is_none());
        assert_eq!(imported.rows.len(), phases.last().unwrap().1);
        (phases, imported.rows)
    };
    let scalar = run(3);
    assert_eq!(run(0), scalar);
    assert_eq!(run(1), scalar);
}

#[test]
fn descriptor_reuse_checks_the_current_bytes_before_each_observation() {
    let source = TestDb::new();
    let (_, identity, _) = seed_two_periods(&source, [7; 20]);
    let writer = ConcreteStateWriter::open(&source.path, identity).unwrap();
    let versions = version_probe::TransitionVersions::new(&writer);
    let mut transition = writer.begin_isolated_transition().unwrap();
    transition.enable_prior_account_reuse();
    transition.apply_phase(&writer, Default::default()).unwrap();
    let check = |valid| {
        assert_eq!(transition.current_view(&writer, false).is_ok(), valid);
        assert_eq!(transition.latest().is_ok(), valid);
    };
    check(true);
    let read = || version_probe::observed_identity(&writer.db, Some(&versions));
    assert_eq!(read().unwrap(), identity);
    let mut changed = identity;
    changed.state_root[0] ^= 1;
    for other in [
        changed,
        ConcreteStateIdentity {
            period: identity.period.checked_next().unwrap(),
            ..identity
        },
    ] {
        writer
            .db
            .put(DESCRIPTOR_KEY, encode_descriptor(other))
            .unwrap();
        assert_eq!(read().unwrap(), other);
        check(false);
    }
    for invalid in [
        vec![],
        vec![0xff],
        [encode_descriptor(identity), vec![0]].concat(),
    ] {
        writer.db.put(DESCRIPTOR_KEY, &invalid).unwrap();
        check(false);
        assert_eq!(
            read().unwrap_err(),
            decode_descriptor(&invalid).unwrap_err()
        );
    }
    writer.db.delete(DESCRIPTOR_KEY).unwrap();
    check(false);
    assert_eq!(
        read().unwrap_err(),
        corrupt("concrete descriptor is missing")
    );
    writer
        .db
        .put(DESCRIPTOR_KEY, encode_descriptor(identity))
        .unwrap();
    assert_eq!(read().unwrap(), identity);
    check(true);
}
