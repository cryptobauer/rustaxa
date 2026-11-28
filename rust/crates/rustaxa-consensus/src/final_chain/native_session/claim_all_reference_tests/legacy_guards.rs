use super::*;

#[test]
fn legacy_capability_guards_reject_exactly() {
    with_claim_all_chain_config(
        "legacy-guards",
        |rewards, _| {
            rewards.fix_claim_all_block_num = 3.into();
            rewards.cornus_period = FinalChainBlockNumber::MAX;
        },
        |chain| {
            for kind in 0..14 {
                let mut s = session(chain);
                let mut r = legacy_request();
                match kind {
                    0 => {
                        s.dpos_state.validator_row_authority =
                            ValidatorRowAuthority::CompatibilityOnly
                    }
                    1 => {
                        s.pending_period = 1.into();
                        r.period = 1.into();
                    }
                    2 => r.caller = [0x77; 20],
                    3 => r.depth = 1,
                    4 => r.depth = 2,
                    5 => r.value = FinalChainNativeValue::new(BigUint::from(2u8)),
                    6 => r.input.push(0),
                    7 => r.input[4] = 1,
                    8 => r.input[35] = 2,
                    9 => r.is_static = true,
                    10 => r.kind = FinalChainNativeCallKind::StaticCall,
                    11 => {
                        r.input[35] = 1;
                        r.value = FinalChainNativeValue::new(BigUint::from(1u8));
                    }
                    12 => {
                        r.input.truncate(4);
                        r.value = FinalChainNativeValue::new(BigUint::from(1u8));
                    }
                    _ => {
                        r.input.pop();
                    }
                }
                let state = ReferenceState::from_snapshot(&session(chain).dpos_state);
                assert_legacy_scope(s, r, &state);
            }
            for (batch, depth, quote) in [(0u8, 0u16, 90_000u64), (1, 0, 45_000), (0, 1, 45_000)] {
                for gas in [quote - 1, quote, quote + 1] {
                    let mut s = session(chain);
                    let before = s.dpos_state.clone();
                    let state = ReferenceState::from_snapshot(&s.dpos_state);
                    let before_rows = state.rows.borrow().clone();
                    let before_accounts = state.accounts.borrow().clone();
                    let mut r = legacy_request();
                    r.input[35] = batch;
                    r.depth = depth;
                    if depth == 1 {
                        r.caller = [0x77; 20];
                    }
                    r.supplied_gas = gas.into();
                    if depth == 1 {
                        assert_legacy_scope(s, r, &state);
                    } else {
                        let q = s.prepare(&r, &state).unwrap();
                        assert_eq!(q.required_gas.as_u64(), quote);
                        let actual = s.invoke(&r, q, &state).unwrap();
                        if gas < quote {
                            assert_eq!(
                                actual,
                                FinalChainNativeInvocationResult::InsufficientGas {
                                    required_gas: q.required_gas
                                }
                            );
                            assert_eq!(s.dpos_state, before);
                            assert_eq!(*state.rows.borrow(), before_rows);
                            assert_eq!(*state.accounts.borrow(), before_accounts);
                        } else {
                            let FinalChainNativeInvocationResult::Completed(out) = actual else {
                                panic!("funded quote edge")
                            };
                            assert_eq!(out.status, FinalChainNativeStatus::Success);
                            assert_eq!(out.gas_used.as_u64(), quote);
                            assert_eq!(out.output, [vec![0u8; 31], vec![1]].concat());
                            if batch == 1 {
                                assert!(out.raw_mutations.is_empty() && out.logs.is_empty());
                            }
                        }
                    }
                }
                let s = session(chain);
                let state = ReferenceState::from_snapshot(&s.dpos_state);
                let mut below = legacy_request();
                below.input[35] = batch;
                below.depth = depth;
                if depth == 1 {
                    below.caller = [0x77; 20];
                }
                below.supplied_gas = (quote - 2).into();
                assert_legacy_scope(s, below, &state);
                if depth == 0 && batch == 0 {
                    for gas in [quote - 1, quote, quote + 1] {
                        let s = session(chain);
                        let state = ReferenceState::from_snapshot(&s.dpos_state);
                        let mut payable = legacy_request();
                        payable.value = FinalChainNativeValue::new(BigUint::from(1u8));
                        payable.supplied_gas = gas.into();
                        assert_legacy_scope(s, payable, &state);
                    }
                }
                let mut s = session(chain);
                let state = ReferenceState::from_snapshot(&s.dpos_state);
                let mut r = legacy_request();
                r.input[35] = batch;
                r.depth = depth;
                if depth == 1 {
                    r.caller = [0x77; 20];
                }
                r.supplied_gas = (quote + 2).into();
                assert_eq!(s.prepare(&r, &state).unwrap().required_gas.as_u64(), quote);
            }
        },
    );
    for pre_magnolia in [true, false] {
        with_claim_all_chain_config(
            "legacy-era-guards",
            |rewards, _| {
                rewards.fix_claim_all_block_num = 3.into();
                rewards.magnolia_period = if pre_magnolia { 3.into() } else { 0.into() };
                rewards.cornus_period = if pre_magnolia {
                    FinalChainBlockNumber::MAX
                } else {
                    2.into()
                };
            },
            |chain| {
                let s = session(chain);
                let state = ReferenceState::from_snapshot(&s.dpos_state);
                assert_legacy_scope(s, legacy_request(), &state);
            },
        );
    }
    for count in [1usize, 3] {
        with_legacy_members_chain("legacy-cardinality", count, |chain| {
            let s = session(chain);
            assert!(s.dpos_state.has_complete_validator_shapes());
            validate_dpos_principal_ledger(&s.dpos_state).unwrap();
            assert_eq!(s.dpos_state.delegator_validators[&DELEGATOR].len(), count);
            let state = ReferenceState::from_snapshot(&s.dpos_state);
            let key = super::super::custody::iterable_count_key(
                &super::super::custody::delegator_validators_prefix(DELEGATOR),
            );
            assert_eq!(
                state.raw_storage(DPOS_CONTRACT_ADDRESS, &key).unwrap(),
                ConcreteRead::Present((count as u32).to_le_bytes().to_vec())
            );
            let prefix = super::super::custody::delegator_validators_prefix(DELEGATOR);
            for (index, validator) in s.dpos_state.delegator_validators[&DELEGATOR]
                .iter()
                .enumerate()
            {
                assert!(s.dpos_state.delegations[validator].contains_key(&DELEGATOR));
                let item = super::super::custody::iterable_item_key(&prefix, index as u32 + 1);
                assert_eq!(
                    state.raw_storage(DPOS_CONTRACT_ADDRESS, &item).unwrap(),
                    ConcreteRead::Present(validator.to_vec())
                );
            }
            assert_legacy_scope(s, legacy_request(), &state);
        });
    }
}
