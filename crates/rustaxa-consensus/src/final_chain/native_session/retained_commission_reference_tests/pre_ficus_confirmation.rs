use super::*;

#[test]
fn pre_ficus_confirmation_retains_authenticated_counter_and_commission_liveness() {
    let public = corpus();
    with_counter_fork_chain(
        "pre-ficus-counter",
        0.into(),
        FinalChainBlockNumber::MAX,
        |chain| {
            let (mut session, state) = seed(chain, &public);
            session.pending_period = 5.into();
            let rows_before = state.rows.borrow().clone();
            let req = mature_confirmation_request(0, &public);
            let quote = session.prepare(&req, &state).unwrap();
            let FinalChainNativeInvocationResult::Completed(out) =
                session.invoke(&req, quote, &state).unwrap()
            else {
                panic!("completed confirmation")
            };
            assert_eq!(out.status, FinalChainNativeStatus::Success);
            assert!(
                session
                    .dpos_state
                    .undelegations
                    .get(&DELEGATOR)
                    .is_none_or(Vec::is_empty)
            );
            assert_eq!(
                checked_undelegations_count(&session.dpos_state, VALIDATOR).unwrap(),
                1
            );
            assert_eq!(
                session
                    .dpos_state
                    .retained_undelegation_counts
                    .get(&VALIDATOR),
                Some(&StoredUndelegationCounter(1))
            );
            let key = custody::validator_key(VALIDATOR);
            assert!(out.raw_mutations.iter().all(|m| m.key != key));
            state.apply_outcome(&out);
            assert_eq!(
                state.rows.borrow().get(&(DPOS_CONTRACT_ADDRESS, key.0)),
                rows_before.get(&(DPOS_CONTRACT_ADDRESS, key.0))
            );
            let canonical =
                canonical_concrete_precompile_storage(&session.dpos_state, true).unwrap();
            let ConcreteRead::Present(actual) =
                state.rows.borrow()[&(DPOS_CONTRACT_ADDRESS, key.0)].clone()
            else {
                panic!("retained validator row")
            };
            assert!(canonical[&(DPOS_CONTRACT_ADDRESS, key.0)].contains(&actual));
            let encoded = encode_dpos_snapshot_rlp(&session.dpos_state).unwrap();
            assert_eq!(rlp::Rlp::new(&encoded).item_count().unwrap(), 26);
            assert_eq!(
                rlp::Rlp::new(&encoded)
                    .at(24)
                    .unwrap()
                    .item_count()
                    .unwrap(),
                1
            );
            session.dpos_state = decode_dpos_snapshot_rlp(&encoded).unwrap();
            // The retained count, rather than the now-empty queue, controls deletion.
            let mut claim = request(1, &public["cases"][1]);
            claim.period = 5.into();
            let quote = session.prepare(&claim, &state).unwrap();
            let FinalChainNativeInvocationResult::Completed(out) =
                session.invoke(&claim, quote, &state).unwrap()
            else {
                panic!("completed commission claim")
            };
            assert_eq!(out.status, FinalChainNativeStatus::Success);
            assert_eq!(
                out.logs[0].data,
                hex_decode(public["cases"][1]["logs"][0]["data"].as_str().unwrap())
            );
            assert!(session.dpos_state.total_stakes.contains_key(&VALIDATOR));
            assert_eq!(
                checked_undelegations_count(&session.dpos_state, VALIDATOR).unwrap(),
                1
            );
        },
    );
}

#[test]
fn pre_ficus_confirmation_raw_faults_abort_without_queue_or_account_changes() {
    let public = corpus();
    with_counter_fork_chain(
        "pre-ficus-counter-faults",
        0.into(),
        FinalChainBlockNumber::MAX,
        |chain| {
            for (key, mode) in [
                custody::validator_key(VALIDATOR),
                custody::rewards_key(VALIDATOR),
            ]
            .into_iter()
            .flat_map(|key| (0..3).map(move |mode| (key, mode)))
            {
                let (mut session, state) = seed(chain, &public);
                session.pending_period = 5.into();
                let before = session.dpos_state.clone();
                let rows = state.rows.borrow().clone();
                let accounts = state.accounts.borrow().clone();
                let fault = KeyFault {
                    key,
                    fault: Fault {
                        state: &state,
                        mode,
                        identity: ConcreteStateIdentity {
                            period: 2.into(),
                            state_root: hex_decode(
                                public["state_before"]["root"].as_str().unwrap(),
                            )
                            .try_into()
                            .unwrap(),
                        },
                    },
                };
                let req = mature_confirmation_request(0, &public);
                let quote = session.prepare(&req, &fault).unwrap();
                let error = session.invoke(&req, quote, &fault).unwrap_err();
                if mode == 0 {
                    assert_eq!(
                        error,
                        FinalChainNativeSessionError::StateRead(
                            FinalChainNativeStateReadError::State(
                                ConcreteReadError::HistoryUnavailable(fault.fault.identity)
                            )
                        )
                    );
                } else {
                    assert!(matches!(
                        error,
                        FinalChainNativeSessionError::RawIntegrity(_)
                    ));
                }
                assert_eq!(session.dpos_state, before);
                assert_eq!(*state.rows.borrow(), rows);
                assert_eq!(*state.accounts.borrow(), accounts);
                assert_eq!(session.next_sequence, 0);
                assert_eq!(
                    session.prepare(&req, &state),
                    Err(FinalChainNativeSessionError::Aborted)
                );
                drop(session);
                let (mut retry, retry_state) = seed(chain, &public);
                retry.pending_period = 5.into();
                let quote = retry.prepare(&req, &retry_state).unwrap();
                let FinalChainNativeInvocationResult::Completed(out) =
                    retry.invoke(&req, quote, &retry_state).unwrap()
                else {
                    panic!("fresh confirmation retry must complete")
                };
                assert_eq!(out.status, FinalChainNativeStatus::Success);
            }
        },
    );
}

#[test]
fn retained_counter_zero_survives_cancel_then_confirm_and_codec_roundtrips() {
    let public = corpus();
    with_reference_chain("zero-counter-cancel-confirm", |chain| {
        let (session, _) = seed(chain, &public);
        let mut snapshot = session.dpos_state;
        // A bounded arithmetic fixture represents an explicitly retained zero;
        // it is not evidence that the pinned Go lifecycle generated this state.
        let id = create_undelegation_v2(
            &mut snapshot,
            DELEGATOR,
            VALIDATOR,
            StoredDposTokenAmount::canonical_u256_after_mutation(U256::zero()),
            5,
        )
        .unwrap();
        set_persisted_undelegations_count(&mut snapshot, VALIDATOR, 0).unwrap();
        let state = ReferenceState::from_snapshot(&snapshot);
        let mut accounts = StagedDposAccountPort::from_state(&state);
        let result = chain
            .apply_dpos_cancel_undelegate_v2(&mut snapshot, &mut accounts, DELEGATOR, VALIDATOR, id)
            .unwrap();
        assert_eq!(result.status_code, 1);
        assert_eq!(queue_undelegations_count(&snapshot, VALIDATOR), 1);
        assert_eq!(
            checked_undelegations_count(&snapshot, VALIDATOR).unwrap(),
            0
        );
        snapshot = decode_dpos_snapshot_rlp(&encode_dpos_snapshot_rlp(&snapshot).unwrap()).unwrap();
        let result = chain
            .apply_dpos_confirm_undelegate(
                &mut snapshot,
                &mut accounts,
                DELEGATOR,
                VALIDATOR,
                5.into(),
            )
            .unwrap();
        assert_eq!(result.status_code, 1);
        assert_eq!(queue_undelegations_count(&snapshot, VALIDATOR), 0);
        assert_eq!(
            checked_undelegations_count(&snapshot, VALIDATOR).unwrap(),
            0
        );
        assert!(snapshot.total_stakes.contains_key(&VALIDATOR));
        assert_eq!(
            decode_dpos_snapshot_rlp(&encode_dpos_snapshot_rlp(&snapshot).unwrap()).unwrap(),
            snapshot
        );
    });
}
