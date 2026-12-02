use super::*;

#[test]
fn captured_probe_matches_existing_pending() {
    for delay in [0, 2] {
        with_fixture(delay, 2, None, |fixture| {
            let chain = fixture.chain();
            let mut captured = fixture.probe();
            let mut old = chain
                .begin_native_execution_probe(
                    REQUEST,
                    EPOCH,
                    1,
                    3.into(),
                    2.into(),
                    CorrectionStage::Historical,
                    fixture.reader(),
                )
                .unwrap();
            let request = fixture.request(0);
            let a = fixture.raw();
            let b = fixture.raw();
            let left = run(&mut captured, &request, &a);
            let right = run(&mut old, &request, &b);
            assert_eq!(left, right);
            assert_eq!(completed(left).status, FinalChainNativeStatus::Success);
            assert_eq!(
                captured.input_aliases(request.id).unwrap(),
                old.input_aliases(request.id).unwrap()
            );
            assert_eq!(
                captured.input_mutations(request.id).unwrap(),
                old.input_mutations(request.id).unwrap()
            );
        });
    }
}

#[test]
fn captured_probe_ignores_native_cache_changes() {
    for poison in [false, true] {
        with_fixture(2, 2, None, |fixture| {
            let prepared = fixture.capture();
            let cache_before = if poison {
                let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let _guard = fixture.chain().dpos_snapshots.lock().unwrap();
                    panic!("test native cache poison");
                }));
                assert!(caught.is_err());
                assert!(fixture.chain().dpos_snapshots.lock().is_err());
                None
            } else {
                let app = fixture.app.as_ref().unwrap();
                let mut current = decode_dpos_snapshot_rlp(
                    &app.final_chain().dpos_snapshot_raw(2).unwrap().unwrap(),
                )
                .unwrap();
                let mut delayed = decode_dpos_snapshot_rlp(
                    &app.final_chain().dpos_snapshot_raw(0).unwrap().unwrap(),
                )
                .unwrap();
                current
                    .validator_metadata
                    .get_mut(&VALIDATOR)
                    .unwrap()
                    .owner = WRONG_OWNER;
                delayed.vote_counts.insert(VALIDATOR, 999);
                delayed.total_vote_count = 999;
                let mut cache = fixture.chain().dpos_snapshots.lock().unwrap();
                cache.insert(2.into(), current);
                cache.insert(0.into(), delayed);
                Some(cache.clone())
            };
            let mut probe = prepared
                .into_execution_probe(REQUEST, EPOCH, 1, fixture.reader())
                .unwrap();
            let raw = fixture.raw();
            let mut mutation = request(0, OWNER, 200, 100_000);
            mutation.period = 3.into();
            let outcome = completed(run(&mut probe, &mutation, &raw));
            assert_eq!(outcome.status, FinalChainNativeStatus::Success);
            apply_raw_mutations(&raw, &outcome);
            let query = fixture.request(1);
            assert_eq!(
                BigUint::from_bytes_be(&completed(run(&mut probe, &query, &raw)).output),
                BigUint::from(10_u64)
            );
            if let Some(before) = cache_before {
                assert_eq!(*fixture.chain().dpos_snapshots.lock().unwrap(), before);
                let mut old = fixture
                    .chain()
                    .begin_native_execution_probe(
                        REQUEST,
                        EPOCH,
                        1,
                        3.into(),
                        2.into(),
                        CorrectionStage::Historical,
                        fixture.reader(),
                    )
                    .unwrap();
                let old_raw = fixture.raw();
                let result = old
                    .prepare(&mutation, &old_raw)
                    .and_then(|quote| old.invoke(&mutation, quote, &old_raw));
                assert!(!matches!(
                    result,
                    Ok(FinalChainNativeInvocationResult::Completed(
                        FinalChainNativeOutcome {
                            status: FinalChainNativeStatus::Success,
                            ..
                        }
                    ))
                ));
            }
        });
    }
}

#[test]
fn captured_probe_uses_captured_delayed_header() {
    with_fixture(2, 2, None, |fixture| {
        let prepared = fixture.capture();
        let mut header = stored_header(fixture.chain(), 0);
        header.state_root = H256::repeat_byte(0xe1);
        put(
            fixture.app.as_ref().unwrap(),
            Column::FinalChainBlkByNumber,
            0_u64.to_le_bytes().to_vec(),
            StoredBlockHeaderRlpOwned::from(&header).into_vec(),
        );
        let mut old = prepared
            .into_execution_probe(REQUEST, EPOCH, 1, fixture.reader())
            .unwrap();
        assert_eq!(
            completed(run(&mut old, &fixture.request(0), &fixture.raw())).status,
            FinalChainNativeStatus::Success
        );
        assert!(
            matches!(fixture.capture().into_execution_probe(REQUEST, EPOCH, 1, fixture.reader()), Err(FinalChainNativeSessionError::Domain(message)) if message.contains("FINAL_CHAIN_DELAYED_IDENTITY_MISSING"))
        );
    });
}

#[test]
fn captured_probe_starts_fresh_after_discard() {
    for abort in [false, true] {
        with_fixture(0, 1, None, |fixture| {
            let mut first = fixture.probe();
            let state = fixture.raw();
            let mut request = request(0, OWNER, 200, 100_000);
            request.period = 2.into();
            let result = completed(run(&mut first, &request, &state));
            assert_eq!(result.status, FinalChainNativeStatus::Success);
            assert!(!result.raw_mutations.is_empty());
            if abort {
                let mut invalid = request.clone();
                invalid.id.sequence = 99;
                assert!(matches!(
                    first.prepare(&invalid, &state),
                    Err(FinalChainNativeSessionError::OutOfSequence { .. })
                ));
                assert!(matches!(
                    first.validate_context(),
                    Err(FinalChainNativeSessionError::Aborted)
                ));
            }
            drop(first);
            let mut fresh = fixture.probe();
            assert_eq!(completed(run(&mut fresh, &request, &fixture.raw())), result);
        });
    }
}

#[test]
fn captured_probe_survives_later_native_row_writes() {
    for changed in [0_u64, 2] {
        with_fixture(2, 2, None, |fixture| {
            let prepared = fixture.capture();
            put(
                fixture.app.as_ref().unwrap(),
                Column::FinalChainMeta,
                native_key(changed),
                vec![0xff],
            );
            let before = contents(&fixture.config.db_path);
            let mut probe = prepared
                .into_execution_probe(REQUEST, EPOCH, 1, fixture.reader())
                .unwrap();
            assert_eq!(
                completed(run(&mut probe, &fixture.request(0), &fixture.raw())).status,
                FinalChainNativeStatus::Success
            );
            assert!(
                fixture
                    .chain()
                    .capture_native_predecessor(
                        3.into(),
                        NativePredecessorLimits {
                            max_retained_source_bytes: 1024 * 1024
                        }
                    )
                    .is_err()
            );
            assert_eq!(contents(&fixture.config.db_path), before);
        });
    }
}
