use super::*;

#[test]
fn phala_escrow_exact_selector_activation_and_trailing_byte_failures() {
    for activation in [1_u64, 2] {
        with_chain_config(
            "native-phala-escrow-boundary",
            FinalChainRewardsConfig {
                magnolia_period: FinalChainBlockNumber::GENESIS,
                phalaenopsis_period: activation.into(),
                cornus_period: 3.into(),
                fix_redelegate_block_num: FinalChainBlockNumber::GENESIS,
                ..Default::default()
            },
            |chain| {
                let mut session = chain.begin_native_session(1.into(), 0.into()).unwrap();
                let before = session.dpos_state.clone();
                let state = RawState::from_snapshot(&before, BTreeMap::new());
                for (sequence, trailing) in [false, true].into_iter().enumerate() {
                    let mut input = DPOS_PHALA_ESCROW_TRANSFER_SELECTOR.to_vec();
                    if trailing {
                        input.push(0);
                    }
                    let req = custody_request(sequence as u64, VALIDATOR, 7, input, 1000);
                    let active = activation == 1 && !trailing;
                    let quote = session.prepare(&req, &state).unwrap();
                    assert_eq!(quote.required_gas.as_u64(), if active { 1000 } else { 0 });
                    let outcome = completed(session.invoke(&req, quote, &state).unwrap());
                    assert_eq!(
                        outcome.status,
                        if active {
                            FinalChainNativeStatus::Success
                        } else {
                            FinalChainNativeStatus::ContractFailure {
                                error: "no method with id: 0x44df8e70".to_owned(),
                            }
                        }
                    );
                    assert_eq!(outcome.gas_used, quote.required_gas);
                    assert!(outcome.raw_mutations.is_empty());
                    assert!(outcome.account_mutations.is_empty());
                    assert!(outcome.logs.is_empty());
                    assert_eq!(session.dpos_state, before);
                }
            },
        );
    }
}

#[test]
fn cornus_boundary_rejects_v2_before_activation_and_runs_it_at_activation() {
    with_chain_config(
        "selected-custody-cornus-h-minus-one",
        FinalChainRewardsConfig {
            magnolia_period: FinalChainBlockNumber::GENESIS,
            cornus_period: 2.into(),
            fix_redelegate_block_num: FinalChainBlockNumber::GENESIS,
            aspen_part_two_period: FinalChainBlockNumber::MAX,
            cacti_period: FinalChainBlockNumber::MAX,
            ..Default::default()
        },
        |chain| {
            let mut session = chain
                .begin_native_session(1.into(), FinalChainBlockNumber::GENESIS)
                .unwrap();
            let before = session.dpos_state.clone();
            let state = RawState::from_snapshot(&before, BTreeMap::new());
            let request = custody_request(
                0,
                VALIDATOR,
                0,
                address_amount_input(DPOS_UNDELEGATE_V2_SELECTOR, VALIDATOR, U256::from(500)),
                DPOS_UNDELEGATE_GAS,
            );
            let quote = session.prepare(&request, &state).unwrap();
            assert_eq!(quote.required_gas, FinalChainGas::ZERO);
            let outcome = completed(session.invoke(&request, quote, &state).unwrap());
            assert_eq!(
                outcome.status,
                FinalChainNativeStatus::ContractFailure {
                    error: "Method not supported".to_owned(),
                }
            );
            assert_eq!(outcome.gas_used, FinalChainGas::ZERO);
            assert!(outcome.raw_mutations.is_empty());
            assert!(outcome.account_mutations.is_empty());
            assert!(outcome.logs.is_empty());
            assert_eq!(session.dpos_state, before);
            let mut simulation = chain.begin_native_simulation(0.into()).unwrap();
            let mut request = request;
            request.period = 0.into();
            let quote = simulation.prepare(&request, &state).unwrap();
            assert_eq!(quote.required_gas, FinalChainGas::ZERO);
            let outcome = completed(simulation.invoke(&request, quote, &state).unwrap());
            assert_eq!(
                outcome.status,
                FinalChainNativeStatus::ContractFailure {
                    error: "Method not supported".to_owned(),
                }
            );
            assert!(outcome.raw_mutations.is_empty());
            assert!(outcome.account_mutations.is_empty());
            assert!(outcome.logs.is_empty());
        },
    );
    with_chain_config_and_ficus(
        "selected-custody-cornus-h",
        FinalChainRewardsConfig {
            magnolia_period: FinalChainBlockNumber::GENESIS,
            cornus_period: 1.into(),
            fix_redelegate_block_num: FinalChainBlockNumber::GENESIS,
            aspen_part_two_period: FinalChainBlockNumber::MAX,
            cacti_period: FinalChainBlockNumber::MAX,
            ..Default::default()
        },
        1.into(),
        |chain| {
            let mut session = chain
                .begin_native_session(1.into(), FinalChainBlockNumber::GENESIS)
                .unwrap();
            let state = RawState::from_snapshot(
                &session.dpos_state,
                BTreeMap::from([(
                    DPOS_CONTRACT_ADDRESS,
                    FinalChainNativeAccount {
                        exists: true,
                        nonce: FinalChainNonce::zero(),
                        balance: BigInt::from(10_000_u64),
                    },
                )]),
            );
            let request = custody_request(
                0,
                VALIDATOR,
                0,
                address_amount_input(DPOS_UNDELEGATE_V2_SELECTOR, VALIDATOR, U256::from(500)),
                DPOS_UNDELEGATE_GAS,
            );

            let outcome = invoke_custody(&mut session, &state, &request);
            assert_eq!(outcome.status, FinalChainNativeStatus::Success);
            assert_eq!(outcome.output, abi_word_from_u64(1));
            assert!(!outcome.raw_mutations.is_empty());
        },
    );
}
