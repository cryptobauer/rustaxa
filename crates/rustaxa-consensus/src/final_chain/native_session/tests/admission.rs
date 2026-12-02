use super::*;

#[test]
fn selector_only_claim_admission_is_read_free_and_finite() {
    with_chain(
        "selector-only-claim",
        FinalChainBlockNumber::GENESIS,
        |chain| {
            let mut state = RawState::fixture();
            state.fail_reads = true;
            for value in [0_u8, 1] {
                let mut simulation = chain
                    .begin_native_simulation(FinalChainBlockNumber::GENESIS)
                    .unwrap();
                let before = simulation.session.dpos_state.clone();
                let mut request = simulation_request(
                    FinalChainBlockNumber::GENESIS,
                    0,
                    DPOS_CLAIM_REWARDS_SELECTOR.to_vec(),
                    40000,
                );
                request.value = FinalChainNativeValue::new(value.into());
                let quote = simulation.prepare(&request, &state).unwrap();
                assert_eq!(
                    quote.required_gas,
                    if value == 0 {
                        40000.into()
                    } else {
                        FinalChainGas::ZERO
                    }
                );
                let outcome = completed(simulation.invoke(&request, quote, &state).unwrap());
                assert_eq!(
                    outcome.status,
                    FinalChainNativeStatus::ContractFailure {
                        error: if value == 0 {
                            "abi: cannot marshal in to go type: length insufficient 0 require 32"
                        } else {
                            "Method is not payable"
                        }
                        .into()
                    }
                );
                assert_eq!(
                    outcome.gas_used,
                    if value == 0 {
                        40000.into()
                    } else {
                        FinalChainGas::ZERO
                    }
                );
                assert!(
                    outcome.account_mutations.is_empty()
                        && outcome.raw_mutations.is_empty()
                        && outcome.logs.is_empty()
                );
                assert_eq!(simulation.session.dpos_state, before);
            }
            let mut simulation = chain
                .begin_native_simulation(FinalChainBlockNumber::GENESIS)
                .unwrap();
            let request = simulation_request(
                FinalChainBlockNumber::GENESIS,
                0,
                DPOS_CLAIM_REWARDS_SELECTOR.to_vec(),
                39999,
            );
            let quote = simulation.prepare(&request, &state).unwrap();
            assert!(matches!(
                simulation.invoke(&request, quote, &state).unwrap(),
                FinalChainNativeInvocationResult::InsufficientGas { .. }
            ));
            for input in [
                [DPOS_CLAIM_REWARDS_SELECTOR.as_slice(), &[0]].concat(),
                DPOS_CLAIM_COMMISSION_REWARDS_SELECTOR.to_vec(),
            ] {
                let mut simulation = chain
                    .begin_native_simulation(FinalChainBlockNumber::GENESIS)
                    .unwrap();
                let request = simulation_request(FinalChainBlockNumber::GENESIS, 0, input, 40000);
                assert_eq!(
                    simulation.prepare(&request, &state),
                    Err(FinalChainNativeSessionError::UnsupportedOperation)
                );
            }
            assert_eq!(state.reads.get(), 0);
        },
    );
}

#[test]
fn nonpayable_and_insufficient_gas_finish_before_erroring_raw_reader() {
    with_chain(
        "early-terminal",
        FinalChainBlockNumber::GENESIS,
        |final_chain| {
            let state = RawState::erroring();
            let mut session = final_chain
                .begin_native_session(1.into(), FinalChainBlockNumber::GENESIS)
                .unwrap();

            let mut nonpayable = request(0, OWNER, 200, 0);
            nonpayable.value = FinalChainNativeValue::new((BigUint::from(1u8) << 300) + 7u8);
            assert!(nonpayable.value.value().bits() > 256);
            let quote = session.prepare(&nonpayable, &state).unwrap();
            assert_eq!(quote.required_gas, FinalChainGas::ZERO);
            let outcome = completed(session.invoke(&nonpayable, quote, &state).unwrap());
            assert_eq!(
                outcome.status,
                FinalChainNativeStatus::ContractFailure {
                    error: "Method is not payable".to_owned(),
                }
            );
            assert_eq!(outcome.gas_used, FinalChainGas::ZERO);
            assert!(outcome.raw_mutations.is_empty());
            assert!(outcome.logs.is_empty());
            assert_eq!(state.reads.get(), 0);

            let insufficient = request(1, OWNER, 200, 19_999);
            let quote = session.prepare(&insufficient, &state).unwrap();
            assert_eq!(quote.required_gas, 20_000.into());
            assert_eq!(
                session.invoke(&insufficient, quote, &state).unwrap(),
                FinalChainNativeInvocationResult::InsufficientGas {
                    required_gas: 20_000.into(),
                }
            );
            assert_eq!(state.reads.get(), 0);
        },
    );
}

#[test]
fn quote_mismatch_is_retryable_but_stale_raw_aborts_the_session() {
    with_chain("stale", FinalChainBlockNumber::GENESIS, |final_chain| {
        let state = RawState::fixture();
        let mut session = final_chain
            .begin_native_session(1.into(), FinalChainBlockNumber::GENESIS)
            .unwrap();
        let original = request(0, OWNER, 200, 20_000);
        let quote = session.prepare(&original, &state).unwrap();

        let mut changed_request = original.clone();
        changed_request.depth = 2;
        assert_eq!(
            session.invoke(&changed_request, quote, &state).unwrap_err(),
            FinalChainNativeSessionError::QuoteMismatch
        );
        let stale_quote = FinalChainNativeGasQuote {
            required_gas: 19_999.into(),
            ..quote
        };
        assert_eq!(
            session.invoke(&original, stale_quote, &state).unwrap_err(),
            FinalChainNativeSessionError::QuoteMismatch
        );

        state.set(
            DPOS_CONTRACT_ADDRESS,
            VALIDATOR_KEY,
            ConcreteRead::Present(vec![0x80]),
        );
        assert!(matches!(
            session.invoke(&original, quote, &state),
            Err(FinalChainNativeSessionError::RawIntegrity(_))
        ));

        // Raw-integrity failure aborts the pending period and cannot retry.
        assert_eq!(
            session.invoke(&original, quote, &state).unwrap_err(),
            FinalChainNativeSessionError::Aborted
        );
        assert_eq!(
            session.prepare(&original, &state).unwrap_err(),
            FinalChainNativeSessionError::Aborted
        );
    });
}

#[test]
fn pre_fix_nested_rejection_is_quoted_and_precedes_raw_reads_and_nonpayability() {
    with_chain("pre-fix", FinalChainBlockNumber::new(2), |final_chain| {
        let state = RawState::erroring();
        let mut session = final_chain
            .begin_native_session(1.into(), FinalChainBlockNumber::GENESIS)
            .unwrap();

        let underfunded_nested = request(0, OWNER, 200, 19_999);
        let quote = session.prepare(&underfunded_nested, &state).unwrap();
        assert_eq!(quote.required_gas, 20_000.into());
        assert_eq!(
            session.invoke(&underfunded_nested, quote, &state).unwrap(),
            FinalChainNativeInvocationResult::InsufficientGas {
                required_gas: 20_000.into(),
            }
        );
        assert_eq!(state.reads.get(), 0);

        let nested = request(1, OWNER, 200, 20_000);
        let quote = session.prepare(&nested, &state).unwrap();
        assert_eq!(quote.required_gas, 20_000.into());
        let outcome = completed(session.invoke(&nested, quote, &state).unwrap());
        assert_eq!(
            outcome.status,
            FinalChainNativeStatus::ContractFailure {
                error: "only top-level calls are allowed".to_owned(),
            }
        );
        assert_eq!(outcome.gas_used, 20_000.into());
        assert!(outcome.raw_mutations.is_empty());
        assert!(outcome.logs.is_empty());
        assert_eq!(state.reads.get(), 0);

        let mut nonpayable_nested = request(2, OWNER, 200, 0);
        nonpayable_nested.value = FinalChainNativeValue::new((BigUint::from(1u8) << 300) + 7u8);
        let quote = session.prepare(&nonpayable_nested, &state).unwrap();
        assert_eq!(quote.required_gas, FinalChainGas::ZERO);
        let outcome = completed(session.invoke(&nonpayable_nested, quote, &state).unwrap());
        assert_eq!(
            outcome.status,
            FinalChainNativeStatus::ContractFailure {
                error: "only top-level calls are allowed".to_owned(),
            }
        );
        assert_eq!(outcome.gas_used, FinalChainGas::ZERO);
        assert_eq!(state.reads.get(), 0);
    });

    with_chain(
        "at-fix-boundary",
        FinalChainBlockNumber::new(1),
        |final_chain| {
            let state = RawState::fixture();
            let mut session = final_chain
                .begin_native_session(1.into(), FinalChainBlockNumber::GENESIS)
                .unwrap();
            let nested = request(0, OWNER, 200, 20_000);
            let quote = session.prepare(&nested, &state).unwrap();
            let outcome = completed(session.invoke(&nested, quote, &state).unwrap());
            assert_eq!(outcome.status, FinalChainNativeStatus::Success);
            assert_eq!(
                outcome.raw_mutations[0].operation,
                FinalChainNativeRawOperation::Put(
                    FinalChainNativeRawValue::new(EXTENDED_VALIDATOR_200.to_vec()).unwrap()
                )
            );
        },
    );
}
