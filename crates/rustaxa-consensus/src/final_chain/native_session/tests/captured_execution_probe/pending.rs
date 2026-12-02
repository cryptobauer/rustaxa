use super::*;

#[test]
fn captured_probe_advances_current_only() {
    for delay in [0, 1, 20] {
        with_fixture(delay, 2, None, |fixture| {
            let current = fixture
                .chain()
                .dpos_snapshot_at_finalized_block(2.into())
                .unwrap();
            let delayed_period = 2_u64.saturating_sub(delay);
            let delayed = fixture
                .chain()
                .dpos_snapshot_at_finalized_block(delayed_period.into())
                .unwrap();
            assert_eq!(current.reward_reference_graph.current_block().unwrap(), 2);
            assert_eq!(
                delayed.reward_reference_graph.current_block().unwrap(),
                delayed_period
            );
            let mut expected = current.clone();
            expected.reward_reference_graph.next_block(3).unwrap();
            let session = fixture
                .chain()
                .native_session_from_captured_states(
                    REQUEST,
                    3.into(),
                    current,
                    delayed_period.into(),
                    delayed.clone(),
                )
                .unwrap();
            assert_eq!(session.dpos_state, expected);
            assert_eq!(
                session
                    .dpos_state
                    .reward_reference_graph
                    .current_block()
                    .unwrap(),
                3
            );
            assert_eq!(session.eligibility_period, delayed_period.into());
            assert_eq!(session.eligibility_state, delayed);
            drop(session);
            let mut probe = fixture.probe();
            let result = completed(run(&mut probe, &fixture.request(0), &fixture.raw()));
            assert_eq!(result.status, FinalChainNativeStatus::Success);
            assert_eq!(
                BigUint::from_bytes_be(&result.output),
                BigUint::from(10_u64)
            );
        });
    }
}

#[test]
fn captured_probe_preserves_period_stage_selection() {
    with_fixture(0, 1, Some(3), |fixture| {
        {
            let mut before = fixture.probe();
            assert_eq!(before.correction_stage(), CorrectionStage::Historical);
            let request = fixture.malformed(20_000);
            let raw = RawState::erroring();
            let quote = before.prepare(&request, &raw).unwrap();
            assert!(matches!(
                before.invoke(&request, quote, &raw),
                Ok(FinalChainNativeInvocationResult::Completed(_))
            ));
        }
        let owner = fixture.chain() as *const FinalChain;
        advance_fixture(fixture);
        assert_eq!(fixture.chain() as *const FinalChain, owner);
        let mut at = fixture.probe();
        assert_eq!(at.correction_stage(), CorrectionStage::SlashingHardError);
        let request = fixture.malformed(20_000);
        let raw = RawState::erroring();
        let quote = at.prepare(&request, &raw).unwrap();
        assert!(matches!(
            at.invoke(&request, quote, &raw),
            Err(FinalChainNativeSessionError::MalformedNestedSlashingProof(
                _
            ))
        ));
        assert_eq!(
            fixture.chain().correction_stage_at(2.into()),
            CorrectionStage::Historical
        );
        let historical = fixture.chain().begin_native_simulation(2.into()).unwrap();
        assert_eq!(historical.correction_stage(), CorrectionStage::Historical);
        let mut historical = historical;
        let mut replay = fixture.malformed(20_000);
        replay.period = 2.into();
        let quote = historical.prepare(&replay, &raw).unwrap();
        assert!(matches!(
            historical.invoke(&replay, quote, &raw),
            Ok(FinalChainNativeInvocationResult::Completed(_))
        ));
    });
}

#[test]
fn captured_probe_preserves_pending_layout_rules() {
    for regime in ["complete", "magnolia", "cornus"] {
        let compatible = regime != "complete";
        for source_period in [0_u64, 2] {
            let rewards = FinalChainRewardsConfig {
                magnolia_period: if regime == "magnolia" {
                    0.into()
                } else {
                    100.into()
                },
                cornus_period: if regime == "cornus" {
                    0.into()
                } else {
                    100.into()
                },
                ..Default::default()
            };
            with_fixture_config(2, 2, None, rewards, |fixture| {
                let app = fixture.app.as_ref().unwrap();
                let raw = app
                    .final_chain()
                    .dpos_snapshot_raw(source_period)
                    .unwrap()
                    .unwrap();
                put(
                    app,
                    Column::FinalChainMeta,
                    native_key(source_period),
                    legacy_five(&raw),
                );
                let captured = fixture
                    .chain()
                    .capture_native_predecessor(
                        3.into(),
                        NativePredecessorLimits {
                            max_retained_source_bytes: 1024 * 1024,
                        },
                    )
                    .unwrap();
                if compatible {
                    let NativePredecessorCapture::Ready(value) = captured else {
                        panic!("native layout compatibility must remain available")
                    };
                    let result = value.into_execution_probe(REQUEST, EPOCH, 1, fixture.reader());
                    if source_period == 2 {
                        let expected =
                            crate::dpos_reward_graph::DposRewardGraphError::GraphHistoryIncomplete
                                .to_string();
                        assert!(
                            matches!(result, Err(FinalChainNativeSessionError::Domain(message)) if message == expected)
                        );
                    } else {
                        let mut probe = result.unwrap();
                        assert_eq!(
                            completed(run(&mut probe, &fixture.request(0), &fixture.raw())).status,
                            FinalChainNativeStatus::Success
                        );
                    }
                } else {
                    assert!(
                        matches!(captured, NativePredecessorCapture::Unavailable(NativePredecessorUnavailable::UnsupportedNativeLayout(period)) if period.as_u64() == source_period)
                    );
                }
            });
        }
    }
    let rewards = FinalChainRewardsConfig {
        magnolia_period: 100.into(),
        cornus_period: 100.into(),
        ..Default::default()
    };
    with_fixture_config(2, 2, None, rewards, |fixture| {
        {
            let mut complete = fixture.probe();
            assert_eq!(
                completed(run(&mut complete, &fixture.request(0), &fixture.raw())).status,
                FinalChainNativeStatus::Success
            );
        }
        let app = fixture.app.as_ref().unwrap();
        let raw = app.final_chain().dpos_snapshot_raw(2).unwrap().unwrap();
        put(
            app,
            Column::FinalChainMeta,
            native_key(2),
            legacy_five(&raw),
        );
        let mut batch = app.create_write_batch();
        app.batch_delete_raw(&mut batch, Column::FinalChainMeta, &native_key(0))
            .unwrap();
        app.commit_write_batch_with_sync(batch, false).unwrap();
        fixture.chain().dpos_snapshots.lock().unwrap().clear();
        assert!(matches!(
            fixture.chain().native_session_from_state(
                Some(REQUEST),
                3.into(),
                decode_dpos_snapshot_rlp(&legacy_five(&raw)).unwrap(),
                NativeSessionOrigin::PendingPeriod,
            ),
            Err(FinalChainNativeSessionError::PreMagnoliaUnsupported)
        ));
    });
}
