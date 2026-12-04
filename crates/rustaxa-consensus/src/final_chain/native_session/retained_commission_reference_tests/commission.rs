use super::*;

#[test]
fn retained_commission_faults_preserve_precedence_and_local_rollback() {
    let public = corpus();
    for activation in [0_u64, 10] {
        with_fork_chain("retained-commission-faults", activation.into(), |chain| {
            for mode in 0..3 {
                let (mut session, state) = seed(chain, &public);
                let before = session.dpos_state.clone();
                let rows = state.rows.borrow().clone();
                let accounts = state.accounts.borrow().clone();
                // Wrong owner wins before the consumed reward read.
                let req = request(0, &public["cases"][0]);
                let fault = Fault {
                    state: &state,
                    mode,
                    identity: ConcreteStateIdentity {
                        period: 2.into(),
                        state_root: hex_decode(public["state_before"]["root"].as_str().unwrap())
                            .try_into()
                            .unwrap(),
                    },
                };
                let quote = session.prepare(&req, &fault).unwrap();
                assert!(matches!(
                    session.invoke(&req, quote, &fault).unwrap(),
                    FinalChainNativeInvocationResult::Completed(FinalChainNativeOutcome {
                        status: FinalChainNativeStatus::ContractFailure { .. },
                        ..
                    })
                ));
                let req = request(1, &public["cases"][1]);
                let quote = session.prepare(&req, &fault).unwrap();
                let error = session.invoke(&req, quote, &fault).unwrap_err();
                if mode == 0 {
                    assert_eq!(
                        error,
                        FinalChainNativeSessionError::StateRead(
                            FinalChainNativeStateReadError::State(
                                ConcreteReadError::HistoryUnavailable(fault.identity)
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
                assert_eq!(
                    session.prepare(&req, &state),
                    Err(FinalChainNativeSessionError::Aborted)
                );
                let (mut fresh, state) = seed(chain, &public);
                invoke(&mut fresh, &state, 0, &public["cases"][1]);
            }
        });
    }
}

#[test]
fn retained_commission_before_phalaenopsis_repeats_pool_until_activation() {
    let public = corpus();
    with_fork_chain("retained-pre-phalaenopsis", 4.into(), |chain| {
        let (mut session, state) = seed(chain, &public);
        let before = session.dpos_state.clone();
        let raw_before = state.rows.borrow().clone();
        let owner_before = state.balance(OWNER);
        let contract_before = state.balance(DPOS_CONTRACT_ADDRESS);
        let reward = BigInt::from(BigUint::from_bytes_be(&u256_to_big_endian(
            before.commission_rewards[&VALIDATOR].amount().as_u256(),
        )));
        assert!(reward > BigInt::default());
        let pre_case = &public["cases"][1];
        for sequence in 0..2 {
            let outcome = invoke(&mut session, &state, sequence, pre_case);
            assert_eq!(outcome.status, FinalChainNativeStatus::Success);
            assert!(outcome.raw_mutations.is_empty());
            state.apply_outcome(&outcome);
            assert_eq!(session.dpos_state, before);
            assert_eq!(*state.rows.borrow(), raw_before);
            assert_eq!(
                checked_undelegations_count(&session.dpos_state, VALIDATOR).unwrap(),
                1
            );
        }
        assert_eq!(state.balance(OWNER), owner_before + &reward * 2);
        assert_eq!(
            state.balance(DPOS_CONTRACT_ADDRESS),
            contract_before - &reward * 2
        );

        session.pending_period = 4.into();
        let mut req = request(2, &public["cases"][1]);
        req.period = 4.into();
        let quote = session.prepare(&req, &state).unwrap();
        let FinalChainNativeInvocationResult::Completed(outcome) =
            session.invoke(&req, quote, &state).unwrap()
        else {
            panic!("completed activation claim")
        };
        assert_eq!(outcome.status, FinalChainNativeStatus::Success);
        assert_eq!(outcome.raw_mutations.len(), 1);
        assert!(matches!(
            outcome.raw_mutations[0].operation,
            FinalChainNativeRawOperation::Put(_)
        ));
        assert_eq!(outcome.logs.len(), 1);
        state.apply_outcome(&outcome);
        assert!(session.dpos_state.commission_rewards[&VALIDATOR].is_zero());
        assert_eq!(
            checked_undelegations_count(&session.dpos_state, VALIDATOR).unwrap(),
            1
        );

        session.pending_period = 5.into();
        req.period = 5.into();
        req.id.sequence = 3;
        let quote = session.prepare(&req, &state).unwrap();
        let FinalChainNativeInvocationResult::Completed(outcome) =
            session.invoke(&req, quote, &state).unwrap()
        else {
            panic!("completed post-activation claim")
        };
        assert_eq!(outcome.status, FinalChainNativeStatus::Success);
        assert_eq!(outcome.raw_mutations.len(), 1);
        assert_eq!(outcome.logs[0].data, vec![0; 32]);
        assert!(session.dpos_state.total_stakes.contains_key(&VALIDATOR));
    });
}

#[test]
fn imported_claim_commission_observes_phalaenopsis_at_the_exact_period() {
    use super::super::prepared_transition::trie_claims;
    let public = corpus();
    with_fork_chain("imported-commission-retention", 4.into(), |chain| {
        let (_, state) = seed(chain, &public);
        let initial = state.balance(OWNER);
        for (i, period) in [3, 3, 4, 5].into_iter().enumerate() {
            let mut req = request(i as u64, &public["cases"][1]);
            req.period = FinalChainBlockNumber::new(period);
            let (gas, PreparedKind::SelectedCustody(operation)) =
                trie_claims::prepare(chain, &req, &state).unwrap()
            else {
                panic!("funded commission claim failed admission")
            };
            let quote = FinalChainNativeGasQuote {
                invocation: req.id,
                required_gas: gas,
            };
            let FinalChainNativeInvocationResult::Completed(result) = trie_claims::execute(
                chain,
                chain.dpos_validator_maximum_stake.as_u256(),
                &req,
                &operation,
                quote,
                &state,
            )
            .unwrap() else {
                panic!("funded commission claim failed")
            };
            assert_eq!(result.status, FinalChainNativeStatus::Success);
            assert_eq!(result.raw_mutations.len(), usize::from(period >= 4));
            assert_eq!(
                result.logs[0].data,
                abi_word_from_u64(if period == 5 { 0 } else { 2 })
            );
            state.apply_outcome(&result);
        }
        assert_eq!(state.balance(OWNER), initial + 6);
    });
}
