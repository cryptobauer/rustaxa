use super::*;

#[test]
fn redelegate_staged_normal_failures_authenticate_state_before_scope() {
    let oracle = oracle();
    let names = [
        "destination_cap_before_insufficient_source",
        "missing_source",
        "missing_destination",
        "missing_source_delegation",
        "insufficient_source",
        "remainder_below_minimum",
        "same_validator",
    ];
    for name in names {
        let case = oracle["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|case| case["name"] == name)
            .unwrap();
        let (chain, storage, path) =
            kernel_chain(if name == "destination_cap_before_insufficient_source" {
                1500
            } else {
                1_000_000
            });
        let mut session = chain.begin_native_session(1.into(), 0.into()).unwrap();
        let before = session.dpos_state.clone();
        let attempt = &case["attempts"][0];
        let raw = AuthenticatedRaw::from_attempt(attempt);
        let request = staged_request(case, 0);
        let quote = session.prepare(&request, &raw).unwrap();
        let outcome = completed(session.invoke(&request, quote, &raw).unwrap());
        assert!(
            matches!(
                outcome.status,
                FinalChainNativeStatus::ContractFailure { .. }
            ),
            "{name}"
        );
        assert!(
            outcome.account_mutations.is_empty()
                && outcome.raw_mutations.is_empty()
                && outcome.logs.is_empty()
        );
        assert_eq!(session.dpos_state, before);
        assert!(!session.aborted);
        let authenticated_reads = raw.reads.borrow().clone();
        // Authenticated semantic failure remains first even outside success scope.
        session.dpos_state.delegation_ledger_history_complete = false;
        raw.reads.borrow_mut().clear();
        let request = staged_request(case, 1);
        let quote = session.prepare(&request, &raw).unwrap();
        assert_eq!(
            completed(session.invoke(&request, quote, &raw).unwrap()).status,
            outcome.status
        );
        assert_eq!(*raw.reads.borrow(), authenticated_reads);
        drop(session);
        drop(chain);
        drop(storage);
        std::fs::remove_dir_all(path).unwrap();
    }
}

#[test]
fn redelegate_staged_reader_and_all_authenticated_row_failures_abort_without_advancement() {
    let oracle = oracle();
    let case = &oracle["cases"][0];
    let (chain, storage, path) = kernel_chain(1_000_000);
    for read in 0..14 {
        for reader_failure in [false, true] {
            let mut session = chain.begin_native_session(1.into(), 0.into()).unwrap();
            let before = session.dpos_state.clone();
            let mut raw = AuthenticatedRaw::from_attempt(&case["attempts"][0]);
            let key = ConcreteStorageKey(
                unhex(
                    case["attempts"][0]["ordered_reads"][read]["key"]
                        .as_str()
                        .unwrap(),
                )
                .try_into()
                .unwrap(),
            );
            if reader_failure {
                // Inject at each actual Rust read, independent of Go success order.
                raw.fail_at = Some(read + 1);
            } else {
                raw.rows.insert(key, vec![0xff]);
            }
            let request = staged_request(case, 0);
            let quote = session.prepare(&request, &raw).unwrap();
            let error = session.invoke(&request, quote, &raw).unwrap_err();
            assert!(
                if reader_failure {
                    matches!(error, FinalChainNativeSessionError::StateRead(_))
                } else {
                    matches!(error, FinalChainNativeSessionError::RawIntegrity(_))
                },
                "{read}: {error:?}"
            );
            assert_eq!(session.dpos_state, before);
            assert!(session.aborted && session.prepared.is_none());
            assert_eq!(session.next_sequence, 0);
        }
    }
    // Missing rows must also be authenticated before returning a normal error.
    for name in [
        "missing_source",
        "missing_destination",
        "missing_source_delegation",
    ] {
        let case = oracle["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|case| case["name"] == name)
            .unwrap();
        let mut raw = AuthenticatedRaw::from_attempt(&case["attempts"][0]);
        let absent = case["attempts"][0]["ordered_reads"]
            .as_array()
            .unwrap()
            .last()
            .unwrap();
        raw.rows.insert(
            ConcreteStorageKey(unhex(absent["key"].as_str().unwrap()).try_into().unwrap()),
            vec![0xff],
        );
        let mut session = chain.begin_native_session(1.into(), 0.into()).unwrap();
        let before = session.dpos_state.clone();
        let request = staged_request(case, 0);
        let quote = session.prepare(&request, &raw).unwrap();
        assert!(matches!(
            session.invoke(&request, quote, &raw),
            Err(FinalChainNativeSessionError::RawIntegrity(_))
        ));
        assert_eq!(session.dpos_state, before);
        assert!(session.aborted);
    }
    drop(chain);
    drop(storage);
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn redelegate_staged_excluded_successes_have_no_effects_or_advancement() {
    let oracle = oracle();
    let (chain, storage, path) = kernel_chain(1_000_000);
    {
        let name = "full_source";
        let case = oracle["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|case| case["name"] == name)
            .unwrap();
        let raw = AuthenticatedRaw::from_attempt(&case["attempts"][0]);
        let mut session = chain.begin_native_session(1.into(), 0.into()).unwrap();
        let before = session.dpos_state.clone();
        let request = staged_request(case, 0);
        let quote = session.prepare(&request, &raw).unwrap();
        assert!(matches!(
            session.invoke(&request, quote, &raw),
            Err(FinalChainNativeSessionError::CustodyScopeUnsupported)
        ));
        assert_eq!(session.dpos_state, before);
        assert!(session.aborted);
    }
    for scope in 0..5 {
        let case = &oracle["cases"][0];
        let mut session = chain.begin_native_session(1.into(), 0.into()).unwrap();
        match scope {
            0 => {
                session
                    .dpos_state
                    .delegations
                    .get_mut(&address(0x32))
                    .unwrap()
                    .remove(&address(0xd1));
            }
            1 => {
                session.dpos_state.delegation_ledger_history_complete = false;
            }
            2 => {
                session
                    .dpos_state
                    .redelegate_same_validator_history_complete = false;
            }
            3 => {
                session.dpos_state.delegator_rewards.insert(
                    address(0x31),
                    StoredDposTokenAmount::canonical_u256_after_mutation(U256::from(1)),
                );
            }
            4 => {
                session
                    .dpos_state
                    .validator_reward_per_stake
                    .insert(address(0x31), vec![1].into());
            }
            _ => unreachable!(),
        }
        let mut raw = AuthenticatedRaw::from_attempt(&case["attempts"][0]);
        if scope == 3 {
            raw.rows.insert(
                rewards_key(address(0x31)),
                encode_rewards(&session.dpos_state, address(0x31)),
            );
        }
        let before = session.dpos_state.clone();
        let request = staged_request(case, 0);
        let quote = session.prepare(&request, &raw).unwrap();
        let result = session.invoke(&request, quote, &raw);
        if scope == 0 {
            // Principal deletion alone leaves corrupt aggregate/cursor/order.
            assert!(
                matches!(result, Err(FinalChainNativeSessionError::Domain(error))
                if error.contains("FINAL_CHAIN_DPOS_PRINCIPAL_AGGREGATE_MISMATCH"))
            );
        } else {
            assert!(
                matches!(
                    result,
                    Err(FinalChainNativeSessionError::CustodyScopeUnsupported)
                ),
                "scope {scope}"
            );
        }
        assert_eq!(session.dpos_state, before);
        assert!(session.aborted);
    }
    drop(chain);
    drop(storage);
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn redelegate_staged_repeat_rejects_stale_or_corrupted_overlay_without_advancement() {
    let oracle = oracle();
    let case = &oracle["cases"][0];
    let (chain, storage, path) = kernel_chain(1_000_000);
    // Every second invocation reads its current overlay again, including rows
    // that did not change (membership and rewards). Corrupt each warm key.
    for target in 0..12 {
        let mut session = chain.begin_native_session(1.into(), 0.into()).unwrap();
        let mut raw = AuthenticatedRaw::from_attempt(&case["attempts"][0]);
        let first = staged_request(case, 0);
        let quote = session.prepare(&first, &raw).unwrap();
        let outcome = completed(session.invoke(&first, quote, &raw).unwrap());
        raw.apply(&outcome.raw_mutations);
        let before = session.dpos_state.clone();
        // Discover the bounded warm key order in a separate disposable session.
        let mut probe = chain.begin_native_session(1.into(), 0.into()).unwrap();
        probe.dpos_state = before.clone();
        probe.next_sequence = 1;
        raw.reads.borrow_mut().clear();
        let request = staged_request(case, 1);
        let quote = probe.prepare(&request, &raw).unwrap();
        probe.invoke(&request, quote, &raw).unwrap();
        let key = raw.reads.borrow()[target];
        raw.rows.insert(key, vec![0xff]);
        raw.reads.borrow_mut().clear();
        let quote = session.prepare(&request, &raw).unwrap();
        assert!(matches!(
            session.invoke(&request, quote, &raw),
            Err(FinalChainNativeSessionError::RawIntegrity(_))
        ));
        assert_eq!(session.dpos_state, before);
        assert!(session.aborted);
        assert_eq!(session.next_sequence, 1);
    }
    drop(chain);
    drop(storage);
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn redelegate_staged_inactive_or_pre_fix_success_scope_is_explicit() {
    let oracle = oracle();
    let case = &oracle["cases"][0];
    for scope in 0..4 {
        let (mut chain, storage, path) = kernel_chain(1_000_000);
        match scope {
            0 => chain.ficus_activation_period = FinalChainBlockNumber::MAX,
            1 => chain.rewards_config.magnolia_period = FinalChainBlockNumber::MAX,
            2 => chain.rewards_config.fix_redelegate_block_num = 1.into(),
            3 => chain.rewards_config.fix_redelegate_block_num = 2.into(),
            _ => unreachable!(),
        }
        let mut session = chain.begin_native_session(1.into(), 0.into()).unwrap();
        let mut raw = AuthenticatedRaw::from_attempt(&case["attempts"][0]);
        for validator in [address(0x31), address(0x32)] {
            raw.rows.insert(
                validator_key(validator),
                session
                    .encode_validator_row(&session.dpos_state, validator)
                    .unwrap(),
            );
        }
        let before = session.dpos_state.clone();
        let mut request = staged_request(case, 0);
        request.depth = 0;
        let quote = session.prepare(&request, &raw).unwrap();
        assert!(
            matches!(
                session.invoke(&request, quote, &raw),
                Err(FinalChainNativeSessionError::CustodyScopeUnsupported)
            ),
            "scope {scope}"
        );
        assert_eq!(session.dpos_state, before);
        assert!(session.aborted);
        drop(session);
        drop(chain);
        drop(storage);
        std::fs::remove_dir_all(path).unwrap();
    }
}
