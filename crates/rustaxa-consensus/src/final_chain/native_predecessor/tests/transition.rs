use super::*;

#[test]
fn native_transition_source_bind_and_drop_preserve_live_state() {
    let mut fixture = Fixture::new(1, false);
    let seed = fixture.records(3, 1, 2);
    install(fixture.storage(), &seed);
    let owner = Arc::new(fixture.owner.take().unwrap());
    let scheduler = owner.reward_scheduler_runtime.lock().unwrap().clone();
    let cache = owner.dpos_snapshots.lock().unwrap().clone();
    let before = rows(fixture.storage());
    let captured = ready(capture(
        &owner,
        3.into(),
        NativePredecessorLimits {
            max_retained_source_bytes: MAX_SOURCE,
        },
    ));
    let binding = captured.into_owned_source(&owner).unwrap();
    binding.validate(&owner).unwrap();
    drop(binding);
    assert_eq!(*owner.reward_scheduler_runtime.lock().unwrap(), scheduler);
    assert_eq!(*owner.dpos_snapshots.lock().unwrap(), cache);
    assert_eq!(rows(fixture.storage()), before);
}

#[test]
fn native_transition_source_rejects_foreign_owner_with_equal_rows() {
    let mut fixture = Fixture::new(1, false);
    let seed = fixture.records(3, 1, 2);
    install(fixture.storage(), &seed);
    let owner = Arc::new(fixture.owner.take().unwrap());
    let mut foreign = Fixture::new(1, false);
    install(foreign.storage(), &seed);
    let foreign_owner = Arc::new(foreign.owner.take().unwrap());
    let before = rows(fixture.storage());
    let foreign_before = rows(foreign.storage());
    let captured = ready(capture(
        &owner,
        3.into(),
        NativePredecessorLimits {
            max_retained_source_bytes: MAX_SOURCE,
        },
    ));
    assert!(captured.into_owned_source(&foreign_owner).is_err());
    let captured = ready(capture(
        &owner,
        3.into(),
        NativePredecessorLimits {
            max_retained_source_bytes: MAX_SOURCE,
        },
    ));
    let binding = captured.into_owned_source(&owner).unwrap();
    assert!(binding.validate(&foreign_owner).is_err());
    assert_eq!(rows(fixture.storage()), before);
    assert_eq!(rows(foreign.storage()), foreign_before);
}

#[test]
fn native_transition_source_rejects_changed_current_or_delayed_bytes() {
    for change_delayed in [false, true] {
        let mut fixture = Fixture::new(1, false);
        let mut seed = fixture.records(3, 1, 2);
        install(fixture.storage(), &seed);
        let changed = encode_dpos_snapshot_rlp(&fixture.snapshot(9)).unwrap();
        let owner = Arc::new(fixture.owner.take().unwrap());
        let captured = ready(capture(
            &owner,
            3.into(),
            NativePredecessorLimits {
                max_retained_source_bytes: MAX_SOURCE,
            },
        ));
        let binding = captured.into_owned_source(&owner).unwrap();
        if change_delayed {
            seed.delayed_native = changed;
        } else {
            seed.current_native = changed;
        }
        install(fixture.storage(), &seed);
        let before = rows(fixture.storage());
        let scheduler = owner.reward_scheduler_runtime.lock().unwrap().clone();
        let cache = owner.dpos_snapshots.lock().unwrap().clone();
        assert!(binding.validate(&owner).is_err());
        assert_eq!(*owner.reward_scheduler_runtime.lock().unwrap(), scheduler);
        assert_eq!(*owner.dpos_snapshots.lock().unwrap(), cache);
        assert_eq!(rows(fixture.storage()), before);
    }
}
