use super::*;
use rustaxa_types::concrete_state::execution::ConcreteExecutionRead;

#[test]
fn sealed_overlay_retains_the_transaction_checkpoint_before_rewards() {
    let path = TestPath::new();
    let lifecycle = ConcreteStateLifecycle::create_fresh_exclusive(
        &path.0,
        [0xea; 32],
        ConcreteStateMutationBatch::default(),
        Vec::new(),
    )
    .unwrap();
    let before = lifecycle.observation().unwrap();
    let (_, marker_rlp) = marker(&before, 0xeb);
    let mut builder = lifecycle.begin_transition(1.into()).unwrap();
    builder
        .apply_initial_overlay(ConcreteBlockOverlayDelta::default())
        .unwrap();
    let checkpoint = builder.current_view().unwrap().identity();
    builder
        .apply_phase(ConcreteObserverPhaseDelta {
            accounts: vec![ConcreteAccountMutation::Upsert {
                address: address(1),
                record: account(0, 1),
            }],
            ..Default::default()
        })
        .unwrap();
    let prepared = builder.seal(&marker_rlp).unwrap();
    assert_eq!(prepared.overlay_transaction_checkpoint(), Some(checkpoint));
    assert_ne!(prepared.next_identity(), checkpoint);
    assert_eq!(lifecycle.observation().unwrap(), before);
    let legacy = transition_test_seal(&lifecycle, &marker_rlp);
    assert_eq!(legacy.overlay_transaction_checkpoint(), None);
}

#[test]
fn detached_transition_failed_phase_and_bad_marker_leave_clean_source_for_retry() {
    let path = TestPath::new();
    let mut owner = ConcreteStateLifecycle::create_fresh_exclusive(
        &path.0,
        [0xb1; 32],
        ConcreteStateMutationBatch::default(),
        Vec::new(),
    )
    .unwrap();
    let before = owner.observation().unwrap();
    let rows = transition_test_rows(&owner);
    let wal = transition_test_wal(&owner);
    let old = owner
        .writer
        .prepare(1.into(), ConcreteStateMutationBatch::default())
        .unwrap();
    let token = owner.writer.prepared_token(&old).unwrap();
    let (marker, marker_rlp) = marker(&before, 0xb2);
    {
        let mut builder = owner.begin_transition(1.into()).unwrap();
        builder
            .apply_phase(ConcreteObserverPhaseDelta::default())
            .unwrap();
        assert!(
            builder
                .apply_phase(ConcreteObserverPhaseDelta {
                    storage: vec![ConcreteStorageMutation {
                        address: [1; 20],
                        key: ConcreteStorageKey([1; 32]),
                        value: Some(Vec::new())
                    }],
                    ..Default::default()
                })
                .is_err()
        );
        assert!(builder.current_view().is_err());
        assert!(
            builder
                .apply_phase(ConcreteObserverPhaseDelta::default())
                .is_err()
        );
        assert!(builder.seal(&marker_rlp).is_err());
    }
    assert!(
        owner
            .begin_transition(1.into())
            .unwrap()
            .seal(&marker_rlp)
            .is_err()
    );
    for bad in [
        FinalChainConcreteExecutionMarker {
            identity: FinalChainConcreteIdentity {
                chain_id: [0; 32],
                ..marker.identity
            },
            ..marker.clone()
        },
        FinalChainConcreteExecutionMarker {
            generation: marker.generation + 1,
            ..marker.clone()
        },
        FinalChainConcreteExecutionMarker {
            period: marker.period + 1,
            ..marker.clone()
        },
        FinalChainConcreteExecutionMarker {
            prior_state: FinalChainConcreteState {
                root: [0; 32],
                ..marker.prior_state
            },
            ..marker.clone()
        },
    ] {
        let mut builder = owner.begin_transition(1.into()).unwrap();
        builder
            .apply_phase(ConcreteObserverPhaseDelta::default())
            .unwrap();
        assert!(
            builder
                .seal(&encode_concrete_execution_marker(&bad))
                .is_err()
        );
    }
    {
        let mut dropped = owner.begin_transition(1.into()).unwrap();
        dropped
            .apply_phase(ConcreteObserverPhaseDelta::default())
            .unwrap();
    }
    assert_eq!(owner.writer.prepared_token(&old).unwrap(), token);
    assert_eq!(owner.observation().unwrap(), before);
    assert_eq!(transition_test_rows(&owner), rows);
    assert_eq!(transition_test_wal(&owner), wal);
    let prepared = transition_test_seal(&owner, &marker_rlp);
    let output = owner.consume_prepared_transition(prepared).unwrap();
    let identity = output.identity();
    let committed = owner
        .commit_observer_approved(output, approval(&marker, &marker_rlp, identity, &[]))
        .unwrap();
    let reopened =
        ConcreteStateLifecycle::open(&path.0, before.identity.chain_id, committed.committed)
            .unwrap();
    assert_eq!(reopened.observation().unwrap(), committed);
}

#[test]
fn detached_transition_private_payload_rejects_foreign_writer_without_sequence_change() {
    let first_path = TestPath::new();
    let second_path = TestPath::new();
    let first = ConcreteStateLifecycle::create_fresh_exclusive(
        &first_path.0,
        [0xd1; 32],
        ConcreteStateMutationBatch::default(),
        Vec::new(),
    )
    .unwrap();
    let second = ConcreteStateLifecycle::create_fresh_exclusive(
        &second_path.0,
        [0xd1; 32],
        ConcreteStateMutationBatch::default(),
        Vec::new(),
    )
    .unwrap();
    let first_token = first.writer.transition_source_token().unwrap();
    let second_token = second.writer.transition_source_token().unwrap();
    let second_rows = transition_test_rows(&second);
    let second_wal = transition_test_wal(&second);
    let mut isolated = first.writer.begin_isolated_transition().unwrap();
    isolated
        .apply_phase(&first.writer, ConcreteObserverPhaseDelta::default())
        .unwrap();
    let sealed = isolated.seal().unwrap();
    assert!(second.writer.prepare_transition_import(sealed).is_err());
    assert_eq!(first.writer.transition_source_token().unwrap(), first_token);
    assert_eq!(
        second.writer.transition_source_token().unwrap(),
        second_token
    );
    assert_eq!(transition_test_rows(&second), second_rows);
    assert_eq!(transition_test_wal(&second), second_wal);
}

#[test]
fn detached_transition_import_rejects_foreign_stale_generation_and_reopened_source() {
    let first_path = TestPath::new();
    let second_path = TestPath::new();
    let chain = [0xc1; 32];
    let mut first = ConcreteStateLifecycle::create_fresh_exclusive(
        &first_path.0,
        chain,
        ConcreteStateMutationBatch::default(),
        Vec::new(),
    )
    .unwrap();
    let mut second = ConcreteStateLifecycle::create_fresh_exclusive(
        &second_path.0,
        chain,
        ConcreteStateMutationBatch::default(),
        Vec::new(),
    )
    .unwrap();
    let before = first.observation().unwrap();
    let second_before = second.observation().unwrap();
    let rows = transition_test_rows(&first);
    let wal = transition_test_wal(&first);
    let second_rows = transition_test_rows(&second);
    let second_wal = transition_test_wal(&second);
    let (_, marker_rlp) = marker(&before, 0xc2);
    assert!(
        second
            .consume_prepared_transition(transition_test_seal(&first, &marker_rlp))
            .is_err()
    );
    assert_eq!(second.observation().unwrap(), second_before);
    assert_eq!(transition_test_rows(&second), second_rows);
    assert_eq!(transition_test_wal(&second), second_wal);
    let stale = transition_test_seal(&first, &marker_rlp);
    let live = first
        .writer
        .prepare(1.into(), ConcreteStateMutationBatch::default())
        .unwrap();
    assert!(first.consume_prepared_transition(stale).is_err());
    assert!(first.writer.prepared_token(&live).is_ok());
    let wrong_generation = transition_test_seal(&first, &marker_rlp);
    first.provenance.generation += 1;
    assert!(first.consume_prepared_transition(wrong_generation).is_err());
    first.provenance.generation -= 1;
    let reopened_token = transition_test_seal(&first, &marker_rlp);
    assert_eq!(first.observation().unwrap(), before);
    assert_eq!(transition_test_rows(&first), rows);
    assert_eq!(transition_test_wal(&first), wal);
    drop(first);
    let mut reopened =
        ConcreteStateLifecycle::open(&first_path.0, chain, before.committed).unwrap();
    assert!(
        reopened
            .consume_prepared_transition(reopened_token)
            .is_err()
    );
    assert_eq!(reopened.observation().unwrap(), before);
    let fresh = transition_test_seal(&reopened, &marker_rlp);
    assert!(reopened.consume_prepared_transition(fresh).is_ok());
    assert!(reopened.begin_transition(1.into()).is_err());
}
