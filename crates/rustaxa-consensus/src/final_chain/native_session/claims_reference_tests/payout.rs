use super::*;

#[test]
fn claim_business_errors_leave_no_account_or_raw_effects() {
    let fixture = fixture();
    with_reference_chain("errors", |chain| {
        let mut session = chain
            .begin_native_session(1.into(), FinalChainBlockNumber::GENESIS)
            .unwrap();
        let state = ReferenceState::from_snapshot(&session.dpos_state);
        for (position, expected) in fixture["errors"].as_array().unwrap().iter().enumerate() {
            let request = fixture_request(1, position as u32, position as u64, expected);
            let quote = session.prepare(&request, &state).unwrap();
            let FinalChainNativeInvocationResult::Completed(outcome) =
                session.invoke(&request, quote, &state).unwrap()
            else {
                panic!("claim failure must complete");
            };
            assert!(matches!(
                outcome.status,
                FinalChainNativeStatus::ContractFailure { .. }
            ));
            assert!(outcome.account_mutations.is_empty());
            assert!(outcome.raw_mutations.is_empty());
            assert!(outcome.logs.is_empty());
        }
    });
}

#[test]
fn claims_preserve_full_width_balances_and_type_account_read_failures() {
    let fixture = fixture();
    let delegator_expected = scenario(&fixture, "delegator_accrued");
    let commission_expected = scenario(&fixture, "commission_accrued");
    with_reference_chain("full-width", |chain| {
        let initial = chain
            .begin_native_session(1.into(), FinalChainBlockNumber::GENESIS)
            .unwrap();
        let state = ReferenceState::from_snapshot(&initial.dpos_state);
        let mut session = rewarded_claim_session(chain, &state);
        let wide = (BigInt::from(1_u8) << 320_usize) + BigInt::from(1_200_u64);
        state.replace_balance(DPOS_CONTRACT_ADDRESS, wide.clone());
        state.replace_balance(DELEGATOR, BigInt::from(-17));
        let transaction = &delegator_expected["transactions"][0];
        let request = fixture_request(2, 0, 0, transaction);
        let quote = session.prepare(&request, &state).unwrap();
        let outcome = match session.invoke(&request, quote, &state).unwrap() {
            FinalChainNativeInvocationResult::Completed(outcome) => outcome,
            result => panic!("full-width claim did not complete: {result:?}"),
        };
        assert_eq!(
            outcome.account_mutations,
            vec![
                FinalChainNativeOrdinaryMutation::BalanceReplace {
                    address: DPOS_CONTRACT_ADDRESS,
                    expected_exists: true,
                    expected: wide.clone(),
                    replacement: &wide - BigInt::from(198_u64),
                },
                FinalChainNativeOrdinaryMutation::BalanceReplace {
                    address: DELEGATOR,
                    expected_exists: true,
                    expected: BigInt::from(-17),
                    replacement: BigInt::from(181_u64),
                },
            ]
        );

        let initial = chain
            .begin_native_session(1.into(), FinalChainBlockNumber::GENESIS)
            .unwrap();
        let missing_state = ReferenceState::from_snapshot(&initial.dpos_state);
        let mut missing_session = rewarded_claim_session(chain, &missing_state);
        missing_state.remove_account(DPOS_CONTRACT_ADDRESS);
        let request = fixture_request(2, 0, 0, transaction);
        let quote = missing_session.prepare(&request, &missing_state).unwrap();
        assert_eq!(
            missing_session.invoke(&request, quote, &missing_state),
            Err(FinalChainNativeSessionError::StateRead(
                FinalChainNativeStateReadError::Invariant(format!(
                    "claims corpus account is unavailable: {DPOS_CONTRACT_ADDRESS:?}"
                ))
            ))
        );
        assert_eq!(
            missing_session.prepare(&request, &missing_state),
            Err(FinalChainNativeSessionError::Aborted)
        );

        let initial = chain
            .begin_native_session(1.into(), FinalChainBlockNumber::GENESIS)
            .unwrap();
        let commission_state = ReferenceState::from_snapshot(&initial.dpos_state);
        let mut commission_session = rewarded_claim_session(chain, &commission_state);
        let commission_wide = (BigInt::from(1_u8) << 384_usize) + BigInt::from(1_200_u64);
        commission_state.replace_balance(DPOS_CONTRACT_ADDRESS, commission_wide.clone());
        commission_state.replace_balance(OWNER, BigInt::from(-17));
        let commission_transaction = &commission_expected["transactions"][0];
        let commission_request = fixture_request(2, 0, 0, commission_transaction);
        let quote = commission_session
            .prepare(&commission_request, &commission_state)
            .unwrap();
        let outcome = match commission_session
            .invoke(&commission_request, quote, &commission_state)
            .unwrap()
        {
            FinalChainNativeInvocationResult::Completed(outcome) => outcome,
            result => panic!("full-width commission claim did not complete: {result:?}"),
        };
        assert_eq!(
            outcome.account_mutations,
            vec![
                FinalChainNativeOrdinaryMutation::BalanceReplace {
                    address: DPOS_CONTRACT_ADDRESS,
                    expected_exists: true,
                    expected: commission_wide.clone(),
                    replacement: &commission_wide - BigInt::from(2_u8),
                },
                FinalChainNativeOrdinaryMutation::BalanceReplace {
                    address: OWNER,
                    expected_exists: true,
                    expected: BigInt::from(-17),
                    replacement: BigInt::from(-15),
                },
            ]
        );

        let initial = chain
            .begin_native_session(1.into(), FinalChainBlockNumber::GENESIS)
            .unwrap();
        let missing_owner_state = ReferenceState::from_snapshot(&initial.dpos_state);
        let mut missing_owner_session = rewarded_claim_session(chain, &missing_owner_state);
        missing_owner_state.remove_account(OWNER);
        let snapshot_before = missing_owner_session.dpos_state.clone();
        let rows_before = missing_owner_state.rows.borrow().clone();
        let commission_request = fixture_request(2, 0, 0, commission_transaction);
        let quote = missing_owner_session
            .prepare(&commission_request, &missing_owner_state)
            .unwrap();
        assert_eq!(
            missing_owner_session.invoke(&commission_request, quote, &missing_owner_state),
            Err(FinalChainNativeSessionError::StateRead(
                FinalChainNativeStateReadError::Invariant(format!(
                    "claims corpus account is unavailable: {OWNER:?}"
                ))
            ))
        );
        assert_eq!(missing_owner_session.dpos_state, snapshot_before);
        assert_eq!(*missing_owner_state.rows.borrow(), rows_before);
    });
}

#[test]
fn zero_delegator_repeat_skips_the_account_lane_entirely() {
    let fixture = fixture();
    let expected = scenario(&fixture, "delegator_accrued");
    with_reference_chain("zero-delegator-account-read", |chain| {
        let initial = chain
            .begin_native_session(1.into(), FinalChainBlockNumber::GENESIS)
            .unwrap();
        let state = ReferenceState::from_snapshot(&initial.dpos_state);
        let mut session = rewarded_claim_session(chain, &state);
        let first = fixture_request(2, 0, 0, &expected["transactions"][0]);
        let quote = session.prepare(&first, &state).unwrap();
        let FinalChainNativeInvocationResult::Completed(first_outcome) =
            session.invoke(&first, quote, &state).unwrap()
        else {
            panic!("first delegator claim must complete");
        };
        assert_eq!(first_outcome.status, FinalChainNativeStatus::Success);
        state.apply_outcome(&first_outcome);

        let second = fixture_request(2, 1, 1, &expected["transactions"][1]);
        let rejecting = RejectAccountReads(&state);
        let quote = session.prepare(&second, &rejecting).unwrap();
        let outcome = match session.invoke(&second, quote, &rejecting).unwrap() {
            FinalChainNativeInvocationResult::Completed(outcome) => outcome,
            result => panic!("zero delegator claim did not complete: {result:?}"),
        };
        assert_eq!(outcome.status, FinalChainNativeStatus::Success);
        assert!(outcome.account_mutations.is_empty());
        assert!(outcome.logs.is_empty());
    });
}
