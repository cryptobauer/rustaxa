use super::*;

#[test]
fn pre_magnolia_commission_guards_and_late_fault_are_atomic() {
    let fixture: Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/native_claims_pre_magnolia/public.json"
    )))
    .unwrap();
    let expected = scenario(&fixture, "commission_accrued");
    for mode in [
        "owner",
        "validator",
        "incomplete",
        "nonlegacy",
        "zero_stake",
        "late_fault",
    ] {
        with_reference_chain_at_magnolia(mode, 3.into(), |chain| {
            let initial = chain.begin_native_session(1.into(), 0.into()).unwrap();
            let state = ReferenceState::from_snapshot(&initial.dpos_state);
            let mut session = rewarded_claim_session(chain, &state);
            let request = fixture_request(2, 0, 0, &expected["transactions"][0]);
            if mode == "owner" {
                state.rows.borrow_mut().insert(
                    (
                        DPOS_CONTRACT_ADDRESS,
                        custody::validator_owner_key(VALIDATOR).0,
                    ),
                    ConcreteRead::Present(vec![0x77]),
                );
            } else if mode == "validator" {
                state.rows.borrow_mut().insert(
                    (DPOS_CONTRACT_ADDRESS, custody::validator_key(VALIDATOR).0),
                    ConcreteRead::Present(vec![1]),
                );
            } else if mode == "incomplete" {
                session.dpos_state.validator_row_authority =
                    ValidatorRowAuthority::CompatibilityOnly;
            } else if mode == "nonlegacy" {
                if let ValidatorRowAuthority::Complete(rows) =
                    &mut session.dpos_state.validator_row_authority
                {
                    rows.insert(VALIDATOR, ValidatorRowShape::Extended);
                } else {
                    panic!("expected complete fixture authority");
                }
            } else if mode == "zero_stake" {
                session
                    .dpos_state
                    .total_stakes
                    .insert(VALIDATOR, StoredDposTokenAmount::default());
            }
            let before = session.dpos_state.clone();
            let rows_before = state.rows.borrow().clone();
            let accounts_before = state.accounts.borrow().clone();
            let quote = session.prepare(&request, &state).unwrap();
            if mode == "late_fault" {
                let reader = LegacyFaultReader {
                    state: &state,
                    fail_key: custody::rewards_key(VALIDATOR),
                    reads_before_failure: std::cell::Cell::new(0),
                };
                assert!(matches!(session.invoke(&request, quote, &reader),
                    Err(FinalChainNativeSessionError::StateRead(FinalChainNativeStateReadError::Invariant(ref s))) if s == "legacy late read fault"));
                assert!(reader.reads_before_failure.get() >= 2);
            } else if mode == "owner" || mode == "validator" || mode == "zero_stake" {
                assert!(matches!(
                    session.invoke(&request, quote, &state),
                    Err(FinalChainNativeSessionError::RawIntegrity(_))
                ));
            } else {
                assert!(matches!(
                    session.invoke(&request, quote, &state),
                    Err(FinalChainNativeSessionError::ClaimsScopeUnsupported)
                ));
            }
            assert_eq!(session.dpos_state, before);
            assert_eq!(*state.rows.borrow(), rows_before);
            assert_eq!(*state.accounts.borrow(), accounts_before);
            assert!(matches!(
                session.invoke(&request, quote, &state),
                Err(FinalChainNativeSessionError::Aborted)
            ));
        });
    }
}

#[test]
fn zero_stake_commission_rejects_inconsistent_live_delegation_references() {
    with_reference_chain("zero-stake", |chain| {
        let mut session = chain
            .begin_native_session(1.into(), FinalChainBlockNumber::GENESIS)
            .unwrap();
        session
            .dpos_state
            .total_stakes
            .insert(VALIDATOR, StoredDposTokenAmount::default());
        let state = ReferenceState::from_snapshot(&session.dpos_state);
        let before = session.dpos_state.clone();
        let rows_before = state.rows.borrow().clone();
        let accounts_before = state.accounts.borrow().clone();
        let fixture = fixture();
        let expected = &scenario(&fixture, "commission_accrued")["transactions"][1];
        let request = fixture_request(1, 0, 0, expected);
        let quote = session.prepare(&request, &state).unwrap();
        assert_eq!(
            session.invoke(&request, quote, &state),
            Err(FinalChainNativeSessionError::Domain(
                "DPoS validator deletion found live delegation references".to_owned()
            ))
        );
        assert_eq!(session.dpos_state, before);
        assert_eq!(*state.rows.borrow(), rows_before);
        assert_eq!(*state.accounts.borrow(), accounts_before);
        assert_eq!(
            session.prepare(&request, &state),
            Err(FinalChainNativeSessionError::Aborted)
        );
    });
}
