use super::*;

#[test]
fn retired_legacy_claim_all_completes_pending_invocation_past_window() {
    with_claim_all_chain_config(
        "legacy-retired-past-window",
        |rewards, _| {
            rewards.fix_claim_all_block_num = 3.into();
            rewards.cornus_period = FinalChainBlockNumber::MAX;
        },
        |chain| {
            let mut pending = session(chain);
            pending.pending_period = 5.into();
            let mut request = legacy_request();
            request.period = 5.into();
            let quote = pending.prepare(&request, &NoNonpayableReads).unwrap();
            assert_eq!(quote.required_gas, FinalChainGas::ZERO);
            let before = pending.dpos_state.clone();
            assert_eq!(
                pending.invoke(&request, quote, &NoNonpayableReads),
                Ok(FinalChainNativeInvocationResult::Completed(
                    FinalChainNativeOutcome {
                        status: FinalChainNativeStatus::ContractFailure {
                            error: "no method with id: 0x09b72e00".into(),
                        },
                        gas_used: FinalChainGas::ZERO,
                        output: vec![],
                        account_mutations: vec![],
                        raw_mutations: vec![],
                        logs: vec![],
                    }
                ))
            );
            assert_eq!(pending.dpos_state, before);
            request.id.sequence = 1;
            request.id.transaction = FinalChainTransactionPosition::new(1);
            request.input.clear();
            let quote = pending.prepare(&request, &NoNonpayableReads).unwrap();
            assert!(pending.invoke(&request, quote, &NoNonpayableReads).is_ok());
        },
    );
}

#[test]
fn retired_legacy_claim_all_preserves_fork_order() {
    with_claim_all_chain_config(
        "legacy-retired-fork-order",
        |rewards, _| {
            rewards.fix_claim_all_block_num = 3.into();
            rewards.fix_redelegate_block_num = 4.into();
            rewards.magnolia_period = 4.into();
            rewards.cornus_period = 5.into();
        },
        |chain| {
            for (period, depth, expected) in [
                (3, 0, "no method with id: 0x09b72e00"),
                (3, 1, "only top-level calls are allowed"),
                (4, 1, "no method with id: 0x09b72e00"),
                (5, 0, "no method with id: 0x09b72e00"),
                (100, 1, "no method with id: 0x09b72e00"),
            ] {
                let mut pending = session(chain);
                pending.pending_period = period.into();
                let mut request = legacy_request();
                request.period = period.into();
                request.depth = depth;
                request.supplied_gas = FinalChainGas::ZERO;
                if depth == 0 {
                    request.value = FinalChainNativeValue::new(1u8.into());
                    request.input.truncate(5);
                } else {
                    request.kind = FinalChainNativeCallKind::StaticCall;
                    request.is_static = true;
                }
                let quote = pending.prepare(&request, &NoNonpayableReads).unwrap();
                assert_eq!(quote.required_gas, FinalChainGas::ZERO);
                let FinalChainNativeInvocationResult::Completed(outcome) =
                    pending.invoke(&request, quote, &NoNonpayableReads).unwrap()
                else {
                    panic!("zero gas quote must permit invocation");
                };
                assert_eq!(
                    outcome.status,
                    FinalChainNativeStatus::ContractFailure {
                        error: expected.into(),
                    }
                );
                assert!(outcome.output.is_empty());
                assert_eq!(outcome.gas_used, FinalChainGas::ZERO);
                assert!(!pending.aborted);
            }
        },
    );
}

#[test]
fn legacy_batch_binds_request_count_order_and_retries_cleanly() {
    with_claim_all_chain_config(
        "legacy-bound",
        |rewards, _| {
            rewards.fix_claim_all_block_num = 3.into();
            rewards.cornus_period = FinalChainBlockNumber::MAX;
        },
        |chain| {
            let make_request = || {
                let mut r = request();
                r.input = DPOS_CLAIM_ALL_REWARDS_BATCH_SELECTOR.to_vec();
                r.input.extend([0u8; 32]);
                r.supplied_gas = 100_000.into();
                r
            };
            for fault in 0..3 {
                let mut s = session(chain);
                let before = s.dpos_state.clone();
                let state = ReferenceState::from_snapshot(&before);
                let raw_before = state.rows.borrow().clone();
                let accounts_before = state.accounts.borrow().clone();
                let r = make_request();
                let q = s.prepare(&r, &state).unwrap();
                assert_eq!(q.required_gas.as_u64(), 90_000);
                let mut wrong = r.clone();
                wrong.input[35] = 1;
                assert_eq!(
                    s.invoke(&wrong, q, &state),
                    Err(FinalChainNativeSessionError::QuoteMismatch)
                );
                let mut wrong_q = q;
                wrong_q.required_gas = 90_001.into();
                assert_eq!(
                    s.invoke(&r, wrong_q, &state),
                    Err(FinalChainNativeSessionError::QuoteMismatch)
                );
                let prefix = super::super::custody::delegator_validators_prefix(DELEGATOR);
                let key = if fault == 0 {
                    super::super::custody::iterable_count_key(&prefix)
                } else {
                    super::super::custody::iterable_item_key(&prefix, fault)
                };
                state.rows.borrow_mut().insert(
                    (DPOS_CONTRACT_ADDRESS, key.0),
                    ConcreteRead::Present(vec![0xff]),
                );
                assert!(s.invoke(&r, q, &state).is_err());
                assert_eq!(s.dpos_state, before);
                assert_eq!(*state.accounts.borrow(), accounts_before);
                assert!(s.aborted);
                *state.rows.borrow_mut() = raw_before.clone();
                let mut retry = session(chain);
                let q = retry.prepare(&r, &state).unwrap();
                let FinalChainNativeInvocationResult::Completed(out) =
                    retry.invoke(&r, q, &state).unwrap()
                else {
                    panic!("funded")
                };
                assert_eq!(out.status, FinalChainNativeStatus::Success);
                assert_eq!(out.output.len(), 32);
                assert_eq!(out.output[31], 1);
                assert_eq!(*state.rows.borrow(), raw_before);
            }
            // Fail the second item serialization after the first item has run.
            let mut failed = session(chain);
            let before = failed.dpos_state.clone();
            let state = ReferenceState::from_snapshot(&before);
            let rows = state.rows.borrow().clone();
            let accounts = state.accounts.borrow().clone();
            let r = make_request();
            let q = failed.prepare(&r, &state).unwrap();
            let fault = LegacySecondSerializationFault {
                base: &state,
                key: super::super::custody::delegation_key(SECOND, DELEGATOR),
                first_key: super::super::custody::delegation_key(VALIDATOR, DELEGATOR),
                first_hits: std::cell::Cell::new(0),
                fault_hits: std::cell::Cell::new(0),
            };
            assert_eq!(
                failed.invoke(&r, q, &fault),
                Err(FinalChainNativeSessionError::StateRead(
                    FinalChainNativeStateReadError::Invariant(
                        "injected second serialization fault".into()
                    )
                ))
            );
            assert!(fault.first_hits.get() > 0);
            assert_eq!(fault.fault_hits.get(), 1);
            assert!(failed.aborted && failed.prepared.is_none());
            assert_eq!(
                failed.invoke(&r, q, &state),
                Err(FinalChainNativeSessionError::Aborted)
            );
            assert_eq!(failed.dpos_state, before);
            assert_eq!(*state.rows.borrow(), rows);
            assert_eq!(*state.accounts.borrow(), accounts);
            let mut control = session(chain);
            let control_state = ReferenceState::from_snapshot(&control.dpos_state);
            let control_q = control.prepare(&r, &control_state).unwrap();
            let expected = control.invoke(&r, control_q, &control_state).unwrap();
            let mut retry = session(chain);
            let retry_q = retry.prepare(&r, &state).unwrap();
            let actual = retry.invoke(&r, retry_q, &state).unwrap();
            assert_eq!(retry_q, control_q);
            assert_eq!(actual, expected);
            assert_eq!(retry.dpos_state, control.dpos_state);
            assert_eq!(*state.rows.borrow(), *control_state.rows.borrow());
            assert_eq!(*state.accounts.borrow(), *control_state.accounts.borrow());
        },
    );
}

#[test]
fn legacy_batch_supported_shapes_and_retirement_precedence() {
    with_claim_all_chain_config(
        "legacy-shapes",
        |rewards, _| {
            rewards.fix_claim_all_block_num = 3.into();
            rewards.cornus_period = FinalChainBlockNumber::MAX;
        },
        |chain| {
            for (batch, depth, value) in [(0u8, 0, 0u8), (0, 0, 1), (1, 0, 0), (0, 1, 0)] {
                let mut s = session(chain);
                let state = ReferenceState::from_snapshot(&s.dpos_state);
                let mut r = request();
                r.depth = depth;
                if depth == 1 {
                    r.caller = [0x77; 20];
                }
                r.value = FinalChainNativeValue::new(BigUint::from(value));
                r.input = DPOS_CLAIM_ALL_REWARDS_BATCH_SELECTOR.to_vec();
                r.input.extend([0u8; 32]);
                r.input[35] = batch;
                r.supplied_gas = 100_000.into();
                let q = s.prepare(&r, &state).unwrap();
                assert_eq!(
                    q.required_gas.as_u64(),
                    if batch == 0 && depth == 0 {
                        90_000
                    } else {
                        45_000
                    }
                );
                let FinalChainNativeInvocationResult::Completed(out) =
                    s.invoke(&r, q, &state).unwrap()
                else {
                    panic!("funded")
                };
                assert_eq!(out.status, FinalChainNativeStatus::Success);
                assert_eq!(out.output, [vec![0u8; 31], vec![1]].concat());
                if batch == 1 || depth == 1 {
                    assert!(out.logs.is_empty() && out.raw_mutations.is_empty());
                }
            }
            for period in [2u64, 3, 4] {
                let mut s = session(chain);
                s.pending_period = period.into();
                let state = ReferenceState::from_snapshot(&s.dpos_state);
                let mut r = request();
                r.period = period.into();
                r.input = DPOS_CLAIM_ALL_REWARDS_BATCH_SELECTOR.to_vec();
                let q = s.prepare(&r, &state).unwrap();
                assert_eq!(q.required_gas.as_u64(), 0);
                let FinalChainNativeInvocationResult::Completed(out) =
                    s.invoke(&r, q, &state).unwrap()
                else {
                    panic!("ABI")
                };
                let expected = if period < 3 {
                    "abi: cannot marshal in to go type: length insufficient 0 require 32"
                } else {
                    "no method with id: 0x09b72e00"
                };
                assert_eq!(
                    out.status,
                    FinalChainNativeStatus::ContractFailure {
                        error: expected.into()
                    }
                );
                assert!(out.raw_mutations.is_empty() && out.logs.is_empty());
            }
        },
    );
}
