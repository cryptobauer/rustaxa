use super::*;

#[cfg(feature = "synthetic-fixtures")]
#[test]
fn committed_receipt_is_returned_only_after_exact_success() {
    let path = TestPath::new();
    let chain = [0x51; 32];
    let mut owner = ConcreteStateLifecycle::create_fresh_exclusive(
        &path.0,
        chain,
        ConcreteStateMutationBatch::default(),
        Vec::new(),
    )
    .unwrap();
    let prior = owner.observation().unwrap();
    let (marker, marker_rlp) = marker(&prior, 0x52);
    owner.stage_execution(&marker_rlp).unwrap();
    let output = owner
        .apply_observer_phase(ConcreteObserverPhaseDelta::default())
        .unwrap();
    let next = output.identity();
    let (committed, receipt) = owner
        .commit_observer_approved_with_receipt(output, approval(&marker, &marker_rlp, next, &[]))
        .unwrap();
    assert_eq!(receipt.identity(), committed.identity);
    assert_eq!(receipt.prior(), prior.committed);
    assert_eq!(receipt.next(), committed.committed);
    assert_eq!(receipt.generation(), committed.generation);
    let reopened = ConcreteStateLifecycle::open(&path.0, chain, committed.committed).unwrap();
    assert_eq!(reopened.observation().unwrap(), committed);

    let bad_path = TestPath::new();
    let mut bad = staged_empty_lifecycle(&bad_path, [0x53; 32], 0x54);
    let pending = bad.pending.as_ref().unwrap().clone();
    let marker_rlp = bad.pending_rlp.clone();
    let stale = bad
        .apply_observer_phase(ConcreteObserverPhaseDelta::default())
        .unwrap();
    let latest = bad
        .apply_observer_phase(ConcreteObserverPhaseDelta::default())
        .unwrap();
    assert!(
        bad.commit_observer_approved_with_receipt(
            stale,
            approval(&pending, &marker_rlp, latest.identity(), &[])
        )
        .is_err()
    );
}

#[cfg(feature = "synthetic-fixtures")]
#[test]
fn committed_receipt_is_not_released_on_actual_write_error() {
    check_commit_write_error(false);
}

#[cfg(feature = "synthetic-fixtures")]
#[test]
fn owner_captures_commit_write_error() {
    check_commit_write_error(true);
}

#[cfg(feature = "synthetic-fixtures")]
fn check_commit_write_error(capture: bool) {
    let path = TestPath::new();
    let spare = TestPath::new();
    let chain = [0x57; 32];
    let mut owner = staged_empty_lifecycle(&path, chain, 0x58);
    let prior = owner.observation().unwrap();
    let pending = owner.pending.as_ref().unwrap().clone();
    let marker_rlp = owner.pending_rlp.clone();
    let output = owner
        .apply_observer_phase(ConcreteObserverPhaseDelta::default())
        .unwrap();
    let approval = approval(&pending, &marker_rlp, output.identity(), &[]);
    let prepared = owner.observer_prepared.take().unwrap();
    assert_eq!(std::sync::Arc::strong_count(&owner.writer.db), 1);
    let spare_db = DB::open_default(&spare.0).unwrap();
    let old = std::mem::replace(&mut owner.writer.db, std::sync::Arc::new(spare_db));
    drop(old);
    let options = Options::default();
    let columns = DB::list_cf(&options, &path.0).unwrap();
    let descriptors = columns
        .iter()
        .map(|name| ColumnFamilyDescriptor::new(name, Options::default()));
    let read_only =
        DB::open_cf_descriptors_read_only(&options, &path.0, descriptors, false).unwrap();
    let spare_db = std::mem::replace(&mut owner.writer.db, std::sync::Arc::new(read_only));
    drop(spare_db);
    let called = std::cell::Cell::new(false);
    let commit =
        || owner.commit_prepared_inner(prepared, approval, |_, _, _, _, _, _| called.set(true));
    let error = if capture {
        let (result, operation) = crate::capture_concrete_failure(|| commit().map_err(Into::into));
        assert_eq!(operation, Some("commit_write"));
        result.unwrap_err().downcast::<ConcreteReadError>().unwrap()
    } else {
        commit().unwrap_err()
    };
    assert!(
        matches!(error, ConcreteReadError::Io(_)),
        "expected actual RocksDB write error: {error:?}"
    );
    assert!(!called.get());
    let after = ConcreteStateLifecycle::inspect_existing(&path.0, chain).unwrap();
    assert_eq!(after, prior);
}

#[test]
fn observer_outputs_are_lifecycle_bound_and_preparation_modes_do_not_mix() {
    let path_a = TestPath::new();
    let path_b = TestPath::new();
    let path_c = TestPath::new();
    let mut observer_a = staged_empty_lifecycle(&path_a, [0x61; 32], 0x62);
    let mut observer_b = staged_empty_lifecycle(&path_b, [0x63; 32], 0x64);
    let output_a = observer_a
        .apply_observer_phase(ConcreteObserverPhaseDelta::default())
        .unwrap();
    let output_b = observer_b
        .apply_observer_phase(ConcreteObserverPhaseDelta::default())
        .unwrap();
    assert!(observer_a.prepared_view(&output_b).is_err());
    assert!(
        observer_a
            .prepare(
                FinalChainBlockNumber::new(1),
                ConcreteStateMutationBatch::default(),
            )
            .is_err()
    );
    assert!(observer_a.prepared_view(&output_a).is_ok());

    let mut cumulative = staged_empty_lifecycle(&path_c, [0x65; 32], 0x66);
    cumulative
        .prepare(
            FinalChainBlockNumber::new(1),
            ConcreteStateMutationBatch::default(),
        )
        .unwrap();
    assert!(
        cumulative
            .apply_observer_phase(ConcreteObserverPhaseDelta::default())
            .is_err()
    );
}
