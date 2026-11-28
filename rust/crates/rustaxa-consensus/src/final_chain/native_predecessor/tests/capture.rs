use super::*;

#[test]
fn native_predecessor_selects_current_delayed_and_period_rules() {
    for (pending, delay, boundary) in [(2, 0, 3), (3, 1, 3), (3, 99, 3), (u64::MAX, 1, u64::MAX)] {
        let mut fixture = Fixture::new(delay, false);
        fixture.owner = Some(
            fixture
                .owner
                .take()
                .unwrap()
                .with_correction_activation(Some(FinalChainBlockNumber::new(boundary))),
        );
        let seed = fixture.records(pending, 4, 5);
        install(fixture.storage(), &seed);
        let before = rows(fixture.storage());
        let value = ready(fixture.capture(pending, MAX_SOURCE));
        assert_seed(&value, &seed);
        assert!(std::ptr::eq(value.owner, fixture.owner()));
        assert_eq!(value.pending_period.as_u64(), pending);
        assert_eq!(
            value.correction_stage,
            if pending >= boundary {
                CorrectionStage::SlashingHardError
            } else {
                CorrectionStage::Historical
            }
        );
        assert_eq!(Arc::ptr_eq(&value.current, &value.delayed), delay == 0);
        assert_eq!(value.current.header.state_root, H256::repeat_byte(5));
        assert_eq!(rows(fixture.storage()), before);
    }
    let fixture = Fixture::new(1, false);
    write(
        fixture.storage(),
        vec![(
            Column::FinalChainMeta,
            FinalChain::DB_META_LAST_NUMBER.to_le_bytes().to_vec(),
            Some(vec![1]),
        )],
    );
    assert_eq!(
        unavailable(fixture.capture(0, MAX_SOURCE)),
        NativePredecessorUnavailable::PendingGenesis
    );
}

#[test]
fn native_predecessor_snapshot_is_one_sequence() {
    let fixture = Fixture::new(1, false);
    let old = fixture.records(3, 7, 8);
    install(fixture.storage(), &old);
    let reader = NativeSourceReader::new(
        fixture.owner(),
        NativePredecessorLimits {
            max_retained_source_bytes: MAX_SOURCE,
        },
    );
    assert_eq!(
        reader
            .snapshot
            .get(
                Column::FinalChainMeta,
                &FinalChain::DB_META_LAST_NUMBER.to_le_bytes()
            )
            .unwrap(),
        Some(2_u64.to_le_bytes().to_vec())
    );
    let new = fixture.records(4, 9, 10);
    let storage = Arc::clone(fixture.storage.as_ref().unwrap());
    let writer_values = new.clone();
    std::thread::spawn(move || install(&storage, &writer_values))
        .join()
        .unwrap();
    let committed = rows(fixture.storage());
    let captured = ready(reader.capture(FinalChainBlockNumber::new(3)));
    assert_seed(&captured, &old);
    let fresh = ready(fixture.capture(4, MAX_SOURCE));
    assert_seed(&fresh, &new);
    assert_seed(&captured, &old);
    assert_eq!(rows(fixture.storage()), committed);
}

#[test]
fn native_predecessor_retained_source_limits_are_exact() {
    for delay in [0, 1] {
        let fixture = Fixture::new(delay, false);
        let seed = fixture.records(3, 1, 2);
        install(fixture.storage(), &seed);
        let before = rows(fixture.storage());
        let value = ready(fixture.capture(3, seed.bytes()));
        assert_seed(&value, &seed);
        assert_eq!(Arc::ptr_eq(&value.current, &value.delayed), delay == 0);
        drop(value);
        assert_eq!(
            unavailable(fixture.capture(3, seed.bytes() - 1)),
            NativePredecessorUnavailable::RetainedSourceLimit
        );
        assert_eq!(
            unavailable(fixture.capture(3, 0)),
            NativePredecessorUnavailable::RetainedSourceLimit
        );
        assert_eq!(rows(fixture.storage()), before);
    }
    let mut budget = RetainedSourceBudget {
        used: usize::MAX - 1,
        limit: usize::MAX,
    };
    assert!(!budget.add(2));
    assert_eq!(budget.used, usize::MAX - 1);
    assert!(budget.add(1));
    assert!(!budget.add(1));
    assert_eq!(budget.used, usize::MAX);
}

#[test]
fn native_predecessor_capture_preserves_complete_database_and_reopen() {
    let mut fixture = Fixture::new(1, false);
    let seed = fixture.records(3, 1, 2);
    install(fixture.storage(), &seed);
    write(
        fixture.storage(),
        vec![(
            Column::DefaultColumn,
            b"unrelated".to_vec(),
            Some(vec![9, 8, 7]),
        )],
    );
    let before = rows(fixture.storage());
    assert_eq!(before.len(), Column::all().len());
    assert!(before.iter().any(|(_, values)| values.is_empty()));
    let value = ready(fixture.capture(3, MAX_SOURCE));
    assert_seed(&value, &seed);
    assert_eq!(rows(fixture.storage()), before);
    drop(value);
    drop(fixture.owner.take());
    drop(fixture.storage.take());
    let mut config = fixture.config.clone();
    config.create_if_missing = false;
    config.create_missing_column_families = false;
    let reopened = Storage::new(config).unwrap();
    assert_eq!(rows(&reopened), before);
    assert_eq!(
        reopened
            .read_snapshot()
            .dpos_snapshot_raw(seed.parent)
            .unwrap(),
        Some(seed.current_native)
    );
    assert!(fixture.root.exists());
    drop(reopened);
}

#[test]
fn native_predecessor_cannot_use_cache_or_advance_rewards() {
    let fixture = Fixture::new(1, false);
    let seed = fixture.records(3, 1, 2);
    install(fixture.storage(), &seed);
    {
        let different = fixture.snapshot(99);
        let mut cache = fixture.owner().dpos_snapshots.lock().unwrap();
        cache.insert(2.into(), different);
        cache.remove(&FinalChainBlockNumber::new(1));
    }
    let cache = fixture.owner().dpos_snapshots.lock().unwrap().clone();
    let config = fixture
        .owner()
        .native_execution_configuration()
        .canonical_bytes()
        .to_vec();
    let before = rows(fixture.storage());
    let value = ready(fixture.capture(3, MAX_SOURCE));
    assert_seed(&value, &seed);
    assert_ne!(value.current.native, cache[&FinalChainBlockNumber::new(2)]);
    assert_eq!(
        fixture.owner().dpos_snapshots.lock().unwrap().clone(),
        cache
    );
    assert_eq!(
        fixture
            .owner()
            .native_execution_configuration()
            .canonical_bytes(),
        config
    );
    assert_eq!(rows(fixture.storage()), before);
}
