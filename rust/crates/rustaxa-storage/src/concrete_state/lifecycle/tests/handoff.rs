use super::*;

#[test]
fn certified_concrete_handoff_retains_writer_and_rejects_old_transition() {
    let path = TestPath::new();
    let chain = [0xab; 32];
    let owner = ConcreteStateLifecycle::create_fresh_exclusive(
        &path.0,
        chain,
        ConcreteStateMutationBatch::default(),
        Vec::new(),
    )
    .unwrap();
    let prior = owner.observation().unwrap();
    let prior_token = owner.writer.transition_source_token().unwrap();
    let database = std::sync::Arc::as_ptr(&owner.writer.db);
    let (_, first_marker) = marker(&prior, 0xac);
    let first = transition_test_seal(&owner, &first_marker);
    let stale = transition_test_seal(&owner, &first_marker);
    let catalog = encode_concrete_storage_catalog(std::iter::empty());
    let first = owner
        .prepare_certified_commit(first, [0xad; 32], catalog.clone())
        .unwrap();
    let (owner, committed) = owner.commit_certified_retaining(first).unwrap();
    assert_eq!(std::sync::Arc::as_ptr(&owner.writer.db), database);
    assert_eq!(owner.observation().unwrap(), committed);
    assert_eq!(committed.committed.period, 1.into());
    assert_eq!(committed.committed.state_root, prior.committed.state_root);
    assert!(committed.pending_marker_rlp.is_empty());
    assert_eq!(
        owner.writer.transition_source_token().unwrap(),
        (prior_token.0, prior_token.1 + 1)
    );
    assert!(
        owner
            .prepare_certified_commit(stale, [0xad; 32], catalog.clone())
            .is_err()
    );

    let (_, second_marker) = marker(&committed, 0xae);
    let mut builder = owner.begin_transition(2.into()).unwrap();
    builder
        .apply_phase(ConcreteObserverPhaseDelta::default())
        .unwrap();
    let second = owner
        .prepare_certified_commit(builder.seal(&second_marker).unwrap(), [0xaf; 32], catalog)
        .unwrap();
    let (owner, next) = owner.commit_certified_retaining(second).unwrap();
    assert_eq!(std::sync::Arc::as_ptr(&owner.writer.db), database);
    assert_eq!(next.committed.period, 2.into());
    assert_eq!(next.committed.state_root, prior.committed.state_root);
    assert_eq!(next.generation, prior.generation + 2);
    assert_eq!(
        owner.writer.transition_source_token().unwrap(),
        (prior_token.0, prior_token.1 + 2)
    );
    drop(owner);
    let reopened = ConcreteStateLifecycle::open(&path.0, chain, next.committed).unwrap();
    assert_eq!(reopened.observation().unwrap(), next);
}

#[test]
fn certified_concrete_handoff_rejects_advanced_writer_sequence_at_same_head() {
    let path = TestPath::new();
    let chain = [0xb1; 32];
    let mut owner = ConcreteStateLifecycle::create_fresh_exclusive(
        &path.0,
        chain,
        ConcreteStateMutationBatch::default(),
        Vec::new(),
    )
    .unwrap();
    let prior = owner.observation().unwrap();
    let initial = owner.writer.transition_source_token().unwrap();
    let (_, raw_marker) = marker(&prior, 0xb2);
    let sealed = transition_test_seal(&owner, &raw_marker);
    let stale = owner
        .prepare_certified_commit(
            sealed,
            [0xb3; 32],
            encode_concrete_storage_catalog(std::iter::empty()),
        )
        .unwrap();

    owner.stage_execution(&raw_marker).unwrap();
    owner.discard_execution(&raw_marker).unwrap();
    assert_eq!(owner.observation().unwrap(), prior);
    assert_eq!(
        owner.writer.transition_source_token().unwrap(),
        (initial.0, initial.1 + 1)
    );
    let rows = transition_test_rows(&owner);
    let error = owner
        .commit_certified_retaining(stale)
        .err()
        .expect("old certified preparation must fail");
    assert!(
        error
            .to_string()
            .contains("certified concrete import is stale or foreign")
    );
    let reopened = ConcreteStateLifecycle::open(&path.0, chain, prior.committed).unwrap();
    assert_eq!(reopened.observation().unwrap(), prior);
    assert_eq!(transition_test_rows(&reopened), rows);
}

#[test]
fn detached_transition_preparation_preserves_store_tokens_and_matches_ordered_probe() {
    use rustaxa_types::concrete_state::execution::ConcreteExecutionRead;
    let path = TestPath::new();
    let chain = [0xa1; 32];
    let address = [0xa2; 20];
    let key = ConcreteStorageKey([0xa3; 32]);
    let mut owner = ConcreteStateLifecycle::create_fresh_exclusive(
        &path.0,
        chain,
        ConcreteStateMutationBatch::default(),
        Vec::new(),
    )
    .unwrap();
    std::sync::Arc::get_mut(&mut owner.writer.db)
        .unwrap()
        .create_cf("transition_empty", &rocksdb::Options::default())
        .unwrap();
    std::sync::Arc::get_mut(&mut owner.writer.db)
        .unwrap()
        .create_cf("transition_extra", &rocksdb::Options::default())
        .unwrap();
    owner
        .writer
        .db
        .put_cf(
            &owner.writer.db.cf_handle("transition_extra").unwrap(),
            b"wal",
            b"keep",
        )
        .unwrap();
    owner.writer.db.flush_wal(true).unwrap();
    let before = owner.observation().unwrap();
    let before_rows = transition_test_rows(&owner);
    let before_wal = transition_test_wal(&owner);
    assert!(!before_wal.is_empty());
    assert!(
        before_rows
            .iter()
            .any(|(name, rows)| name == "transition_empty" && rows.is_empty())
    );
    let old = owner
        .writer
        .prepare(1.into(), ConcreteStateMutationBatch::default())
        .unwrap();
    let old_token = owner.writer.prepared_token(&old).unwrap();
    let (marker, marker_rlp) = marker(&before, 0xa4);
    let first_delta = ConcreteObserverPhaseDelta {
        accounts: vec![ConcreteAccountMutation::Upsert {
            address,
            record: account(1, 10),
        }],
        ..Default::default()
    };
    let second_delta = ConcreteObserverPhaseDelta {
        storage: vec![
            ConcreteStorageMutation {
                address,
                key,
                value: Some(vec![7]),
            },
            ConcreteStorageMutation {
                address,
                key,
                value: None,
            },
            ConcreteStorageMutation {
                address,
                key,
                value: Some(vec![9]),
            },
        ],
        ..Default::default()
    };
    let (prepared, isolated_output, expected_identity) = {
        let mut probe = owner.borrow_execution_probe().unwrap();
        let mut builder = owner.begin_transition(1.into()).unwrap();
        assert_eq!(builder.current_view().unwrap().identity(), before.committed);
        probe.prepare_observer_phase(first_delta.clone()).unwrap();
        let first = builder.apply_phase(first_delta).unwrap();
        assert_eq!(first.identity(), probe.current_view().unwrap().identity());
        probe.prepare_observer_phase(second_delta.clone()).unwrap();
        let last = builder.apply_phase(second_delta).unwrap();
        assert_eq!(last.identity(), probe.current_view().unwrap().identity());
        assert_eq!(
            builder
                .current_view()
                .unwrap()
                .storage(address, key)
                .unwrap(),
            ConcreteRead::Present(vec![9])
        );
        assert_eq!(
            builder.current_view().unwrap().account(address).unwrap(),
            probe.current_view().unwrap().account(address).unwrap()
        );
        assert_eq!(owner.writer.prepared_token(&old).unwrap(), old_token);
        let identity = last.identity();
        (builder.seal(&marker_rlp).unwrap(), last, identity)
    };
    assert_eq!(prepared.next_identity(), expected_identity);
    assert_eq!(
        prepared.changed_accounts(),
        isolated_output.changed_accounts()
    );
    assert_eq!(owner.observation().unwrap(), before);
    assert_eq!(transition_test_rows(&owner), before_rows);
    assert_eq!(transition_test_wal(&owner), before_wal);
    let output = owner.consume_prepared_transition(prepared).unwrap();
    assert_eq!(output.identity(), expected_identity);
    assert!(owner.writer.prepared_token(&old).is_err());
    assert!(owner.prepared_view(&isolated_output).is_err());
    assert_eq!(
        owner
            .prepared_view(&output)
            .unwrap()
            .storage(address, key)
            .unwrap(),
        ConcreteRead::Present(vec![9])
    );
    assert_eq!(owner.observation().unwrap().pending_marker_rlp, marker_rlp);
    let catalog = [ConcreteStorageSlot {
        address,
        key: key.0,
    }];
    let committed = owner
        .commit_observer_approved(
            output,
            approval(&marker, &marker_rlp, expected_identity, &catalog),
        )
        .unwrap();
    let reopened = ConcreteStateLifecycle::open(&path.0, chain, committed.committed).unwrap();
    assert_eq!(reopened.observation().unwrap(), committed);
    assert_eq!(
        reopened.prior_reader().storage(address, key).unwrap(),
        ConcreteRead::Present(vec![9])
    );
    assert_eq!(
        reopened.prior_reader().account(address).unwrap(),
        isolated_output.changed_accounts()[0].account
    );
}
