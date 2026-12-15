use super::*;

#[test]
fn public_final_account_nodes_keep_reachable_overlay_and_fail_before_write() {
    use super::super::super::reader::{
        ConcreteStorageInventoryError, ConcreteStorageInventoryLimits,
    };
    let path = TestPath::new();
    let chain_id = [0x72; 32];
    let mut owner = ConcreteStateLifecycle::create_fresh_exclusive(
        &path.0,
        chain_id,
        ConcreteStateMutationBatch {
            accounts: vec![ConcreteAccountMutation::Upsert {
                address: address(1),
                record: account(0, 10),
            }],
            ..Default::default()
        },
        Vec::new(),
    )
    .unwrap();
    let prior = owner.observation().unwrap();
    let (marker, marker_rlp) = marker(&prior, 0x73);
    owner.stage_execution(&marker_rlp).unwrap();
    let first = owner
        .apply_observer_phase(ConcreteObserverPhaseDelta {
            accounts: (2..32)
                .map(|i| ConcreteAccountMutation::Upsert {
                    address: address(i),
                    record: account(0, u64::from(i)),
                })
                .collect(),
            ..Default::default()
        })
        .unwrap();
    let first_rows = owner.observer_prepared.as_ref().unwrap().rows.clone();
    assert!(matches!(
        rustaxa_types::concrete_state::execution::ConcreteExecutionRead::account(
            &owner.prepared_view(&first).unwrap(),
            address(2)
        )
        .unwrap(),
        ConcreteRead::Present(_)
    ));
    let final_output = owner
        .apply_observer_phase(ConcreteObserverPhaseDelta {
            accounts: vec![ConcreteAccountMutation::Upsert {
                address: address(1),
                record: account(1, 11),
            }],
            ..Default::default()
        })
        .unwrap();
    let before = owner.observer_prepared.as_ref().unwrap().rows.clone();
    let limits = ConcreteStorageInventoryLimits {
        max_nodes: 10_000,
        max_leaves: 1_000,
        max_value_bytes: 1_000_000,
    };
    let mut prepared = owner.observer_prepared.take().unwrap();
    let too_small = ConcreteStorageInventoryLimits {
        max_nodes: 0,
        ..limits
    };
    assert!(matches!(
        owner
            .writer
            .retain_final_trie_nodes(&mut prepared, too_small),
        Err(ConcreteStorageInventoryError::LimitExceeded { .. })
    ));
    assert_eq!(prepared.rows, before);
    let root_key = RowKey {
        column: "2",
        key: final_output.identity().state_root.to_vec().into(),
    };
    let original_root = prepared.rows.remove(&root_key).unwrap();
    assert!(
        owner
            .writer
            .retain_final_trie_nodes(&mut prepared, limits)
            .is_err()
    );
    prepared.rows.insert(root_key.clone(), vec![0xff]);
    assert!(
        owner
            .writer
            .retain_final_trie_nodes(&mut prepared, limits)
            .is_err()
    );
    prepared.rows.insert(root_key, original_root);
    owner
        .writer
        .retain_final_trie_nodes(&mut prepared, limits)
        .unwrap();
    assert!(first_rows.iter().any(|(key, value)| key.column == "2"
        && key.key.as_ref() != first.identity().state_root
        && prepared.rows.get(key) == Some(value)));
    assert!(
        before
            .iter()
            .any(|(key, _)| key.column == "2" && !prepared.rows.contains_key(key))
    );
    assert!(
        before
            .iter()
            .filter(|(key, _)| key.column != "2")
            .all(|(key, value)| prepared.rows.get(key) == Some(value))
    );
    owner.observer_prepared = Some(prepared);
    let final_identity = final_output.identity();
    let committed = owner
        .commit_observer_final_trie_nodes(
            final_output,
            approval(&marker, &marker_rlp, final_identity, &[]),
            limits,
        )
        .unwrap();
    assert_eq!(committed.pending_marker_rlp, Vec::<u8>::new());
    let reopened = ConcreteStateLifecycle::open(&path.0, chain_id, committed.committed).unwrap();
    assert!(matches!(
        reopened.prior_reader().account(address(2)).unwrap(),
        ConcreteRead::Present(_)
    ));
    drop(reopened);
    let prior_reader = super::super::super::reader::ConcreteStateReader::open_historical_read_only(
        &path.0,
        committed.committed,
        prior.committed,
    )
    .unwrap();
    assert!(matches!(
        prior_reader.account(address(1)).unwrap(),
        ConcreteRead::Present(_)
    ));
}

#[test]
fn public_final_account_limit_failure_retains_marker_and_allows_retry() {
    use super::super::super::reader::{
        ConcreteStorageInventoryError, ConcreteStorageInventoryLimits,
    };
    let path = TestPath::new();
    let chain = [0x81; 32];
    let mut owner = ConcreteStateLifecycle::create_fresh_exclusive(
        &path.0,
        chain,
        ConcreteStateMutationBatch::default(),
        Vec::new(),
    )
    .unwrap();
    let prior = owner.observation().unwrap();
    let (marker, marker_rlp) = marker(&prior, 0x82);
    owner.stage_execution(&marker_rlp).unwrap();
    let delta = ConcreteObserverPhaseDelta {
        accounts: vec![ConcreteAccountMutation::Upsert {
            address: address(9),
            record: account(0, 7),
        }],
        ..Default::default()
    };
    let output = owner.apply_observer_phase(delta.clone()).unwrap();
    let final_identity = output.identity();
    let limits = ConcreteStorageInventoryLimits {
        max_nodes: 0,
        max_leaves: 100,
        max_value_bytes: 10_000,
    };
    assert!(matches!(
        owner.commit_observer_final_trie_nodes(
            output,
            approval(&marker, &marker_rlp, final_identity, &[]),
            limits
        ),
        Err(ConcreteStorageInventoryError::LimitExceeded { .. })
    ));
    let after = ConcreteStateLifecycle::inspect_existing(&path.0, chain).unwrap();
    assert_eq!(after.committed, prior.committed);
    assert_eq!(after.pending_marker_rlp, marker_rlp);
    let mut retry = ConcreteStateLifecycle::open(&path.0, chain, prior.committed).unwrap();
    let output = retry.apply_observer_phase(delta).unwrap();
    assert_eq!(output.identity(), final_identity);
    let limits = ConcreteStorageInventoryLimits {
        max_nodes: 100,
        ..limits
    };
    let committed = retry
        .commit_observer_final_trie_nodes(
            output,
            approval(&marker, &marker_rlp, final_identity, &[]),
            limits,
        )
        .unwrap();
    assert!(committed.pending_marker_rlp.is_empty());
}

#[test]
fn public_final_account_empty_root_and_stale_output() {
    use super::super::super::reader::ConcreteStorageInventoryLimits;
    let limits = ConcreteStorageInventoryLimits {
        max_nodes: 0,
        max_leaves: 0,
        max_value_bytes: 0,
    };
    let path = TestPath::new();
    let chain = [0x83; 32];
    let mut owner = ConcreteStateLifecycle::create_fresh_exclusive(
        &path.0,
        chain,
        ConcreteStateMutationBatch::default(),
        Vec::new(),
    )
    .unwrap();
    let prior = owner.observation().unwrap();
    let (marker, marker_rlp) = marker(&prior, 0x84);
    owner.stage_execution(&marker_rlp).unwrap();
    let stale = owner
        .apply_observer_phase(ConcreteObserverPhaseDelta::default())
        .unwrap();
    let latest = owner
        .apply_observer_phase(ConcreteObserverPhaseDelta::default())
        .unwrap();
    let final_identity = latest.identity();
    assert!(
        owner
            .commit_observer_final_trie_nodes(
                stale,
                approval(&marker, &marker_rlp, final_identity, &[]),
                limits
            )
            .is_err()
    );
    let mut retry = ConcreteStateLifecycle::open(&path.0, chain, prior.committed).unwrap();
    let output = retry
        .apply_observer_phase(ConcreteObserverPhaseDelta::default())
        .unwrap();
    let committed = retry
        .commit_observer_final_trie_nodes(
            output,
            approval(&marker, &marker_rlp, final_identity, &[]),
            limits,
        )
        .unwrap();
    assert!(committed.pending_marker_rlp.is_empty());
}
