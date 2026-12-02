use super::*;

#[test]
fn selected_v1_terminal_confirmation_deletes_validator_in_source_order() {
    with_chain_ficus(
        "selected-v1-terminal",
        FinalChainBlockNumber::GENESIS,
        |chain| {
            let mut session = chain
                .begin_native_session(1.into(), FinalChainBlockNumber::GENESIS)
                .unwrap();
            let state = RawState::from_snapshot(
                &session.dpos_state,
                BTreeMap::from([
                    (
                        DPOS_CONTRACT_ADDRESS,
                        FinalChainNativeAccount {
                            exists: true,
                            nonce: FinalChainNonce::zero(),
                            balance: BigInt::from(10_000_u64),
                        },
                    ),
                    (
                        VALIDATOR,
                        FinalChainNativeAccount {
                            exists: true,
                            nonce: FinalChainNonce::zero(),
                            balance: BigInt::default(),
                        },
                    ),
                ]),
            );
            let undelegate = custody_request(
                0,
                VALIDATOR,
                0,
                address_amount_input(DPOS_UNDELEGATE_SELECTOR, VALIDATOR, U256::from(10_000)),
                DPOS_UNDELEGATE_GAS,
            );
            let outcome = invoke_custody(&mut session, &state, &undelegate);
            apply_raw_mutations(&state, &outcome);

            let confirm = custody_request(
                1,
                VALIDATOR,
                0,
                address_word_input(DPOS_CONFIRM_UNDELEGATE_SELECTOR, VALIDATOR),
                DPOS_DEFAULT_METHOD_GAS,
            );
            let confirmed = invoke_custody(&mut session, &state, &confirm);
            assert_eq!(confirmed.status, FinalChainNativeStatus::Success);
            let expected_prefix = vec![
                ConcreteStorageKey(concrete_storage_key(&[&[3, 0], &VALIDATOR, &VALIDATOR])),
                ConcreteStorageKey(concrete_storage_key(&[
                    &[3, 1],
                    &VALIDATOR,
                    &[2],
                    &1_u32.to_le_bytes(),
                ])),
                ConcreteStorageKey(concrete_storage_key(&[
                    &[3, 1],
                    &VALIDATOR,
                    &[2],
                    &VALIDATOR,
                ])),
                ConcreteStorageKey(concrete_storage_key(&[&[3, 1], &VALIDATOR, &[1]])),
                ConcreteStorageKey(concrete_storage_key(&[&[0, 0], &VALIDATOR])),
                ConcreteStorageKey(concrete_storage_key(&[&[0, 1], &VALIDATOR])),
                ConcreteStorageKey(concrete_storage_key(&[&[0, 3], &VALIDATOR])),
                ConcreteStorageKey(concrete_storage_key(&[&[0, 4], &VALIDATOR])),
                ConcreteStorageKey(concrete_storage_key(&[&[0, 2], &VALIDATOR])),
            ];
            assert_eq!(
                confirmed.raw_mutations[..expected_prefix.len()]
                    .iter()
                    .map(|mutation| mutation.key)
                    .collect::<Vec<_>>(),
                expected_prefix
            );
            assert_eq!(confirmed.raw_mutations.len(), 13);
            assert!(
                confirmed
                    .raw_mutations
                    .iter()
                    .enumerate()
                    .all(|(index, mutation)| matches!(index, 3 | 11)
                        || mutation.operation == FinalChainNativeRawOperation::Delete)
            );
            assert_eq!(confirmed.account_mutations.len(), 2);
            assert_eq!(confirmed.logs.len(), 1);
        },
    );
}

#[test]
fn selected_v1_confirmation_accepts_pre_magnolia_deleted_validator() {
    with_chain_ficus(
        "selected-v1-legacy-deleted-validator",
        FinalChainBlockNumber::GENESIS,
        |chain| {
            let mut session = chain
                .begin_native_session(1.into(), FinalChainBlockNumber::GENESIS)
                .unwrap();
            let mut legacy = session.dpos_state.clone();
            let mut legacy_contract = empty_account();
            legacy_contract
                .balance
                .replace_after_mutation(U256::from(10_000_u64));
            let mut legacy_accounts = HashMap::from([(DPOS_CONTRACT_ADDRESS, legacy_contract)]);
            let outcome = chain
                .apply_dpos_undelegate(
                    &mut legacy,
                    &mut legacy_accounts,
                    VALIDATOR,
                    VALIDATOR,
                    U256::from(10_000_u64).to_big_endian().to_vec(),
                    1.into(),
                )
                .unwrap();
            assert_eq!(outcome.status_code, 1);
            remove_dpos_validator(&mut legacy, VALIDATOR, true).unwrap();
            assert!(!legacy.total_stakes.contains_key(&VALIDATOR));
            assert!(find_undelegation(&legacy, VALIDATOR, VALIDATOR).is_some());
            session.dpos_state = legacy.clone();

            let state = RawState::from_snapshot(
                &legacy,
                BTreeMap::from([
                    (
                        DPOS_CONTRACT_ADDRESS,
                        FinalChainNativeAccount {
                            exists: true,
                            nonce: FinalChainNonce::zero(),
                            balance: BigInt::from(10_000_u64),
                        },
                    ),
                    (
                        VALIDATOR,
                        FinalChainNativeAccount {
                            exists: false,
                            nonce: FinalChainNonce::zero(),
                            balance: BigInt::default(),
                        },
                    ),
                ]),
            );
            let confirm = custody_request(
                0,
                VALIDATOR,
                0,
                address_word_input(DPOS_CONFIRM_UNDELEGATE_SELECTOR, VALIDATOR),
                DPOS_DEFAULT_METHOD_GAS,
            );
            let confirmed = invoke_custody(&mut session, &state, &confirm);
            assert_eq!(confirmed.status, FinalChainNativeStatus::Success);
            assert_eq!(confirmed.raw_mutations.len(), 4);
            assert!(confirmed.raw_mutations.iter().all(|mutation| {
                mutation.key != ConcreteStorageKey(concrete_storage_key(&[&[0, 0], &VALIDATOR]))
            }));
            assert_eq!(confirmed.account_mutations.len(), 2);
            assert_eq!(confirmed.logs.len(), 1);
        },
    );
}

#[test]
fn ficus_boundary_controls_surviving_validator_write() {
    const DELEGATOR: [u8; 20] = [0x53; 20];
    for (name, ficus_activation, expected_active) in [
        ("selected-custody-ficus-h-minus-one", 2.into(), false),
        ("selected-custody-ficus-h", 1.into(), true),
    ] {
        with_chain_config_and_ficus(
            name,
            FinalChainRewardsConfig {
                magnolia_period: FinalChainBlockNumber::GENESIS,
                cornus_period: FinalChainBlockNumber::GENESIS,
                fix_redelegate_block_num: FinalChainBlockNumber::GENESIS,
                aspen_part_two_period: FinalChainBlockNumber::MAX,
                cacti_period: FinalChainBlockNumber::MAX,
                ..Default::default()
            },
            ficus_activation,
            |chain| {
                assert_eq!(chain.ficus_active_at(1.into()), expected_active);
                let mut session = chain
                    .begin_native_session(1.into(), FinalChainBlockNumber::GENESIS)
                    .unwrap();
                let state = RawState::from_snapshot(
                    &session.dpos_state,
                    BTreeMap::from([
                        (
                            DPOS_CONTRACT_ADDRESS,
                            FinalChainNativeAccount {
                                exists: true,
                                nonce: FinalChainNonce::zero(),
                                balance: BigInt::from(10_000_u64),
                            },
                        ),
                        (
                            DELEGATOR,
                            FinalChainNativeAccount {
                                exists: false,
                                nonce: FinalChainNonce::zero(),
                                balance: BigInt::default(),
                            },
                        ),
                    ]),
                );

                let delegate = custody_request(
                    0,
                    DELEGATOR,
                    500,
                    address_word_input(DPOS_DELEGATE_SELECTOR, VALIDATOR),
                    DPOS_DELEGATE_GAS,
                );
                let outcome = invoke_custody(&mut session, &state, &delegate);
                apply_raw_mutations(&state, &outcome);
                let undelegate = custody_request(
                    1,
                    DELEGATOR,
                    0,
                    address_amount_input(DPOS_UNDELEGATE_V2_SELECTOR, VALIDATOR, U256::from(500)),
                    DPOS_UNDELEGATE_GAS,
                );
                let outcome = invoke_custody(&mut session, &state, &undelegate);
                apply_raw_mutations(&state, &outcome);

                let confirm = custody_request(
                    2,
                    DELEGATOR,
                    0,
                    address_id_input(DPOS_CONFIRM_UNDELEGATE_V2_SELECTOR, VALIDATOR, 1),
                    DPOS_SET_COMMISSION_GAS,
                );
                let outcome = invoke_custody(&mut session, &state, &confirm);
                assert_eq!(outcome.status, FinalChainNativeStatus::Success);
                let validator_key =
                    ConcreteStorageKey(concrete_storage_key(&[&[0, 0], &VALIDATOR]));
                let validator_writes = outcome
                    .raw_mutations
                    .iter()
                    .filter(|mutation| mutation.key == validator_key)
                    .count();
                assert_eq!(validator_writes, usize::from(expected_active));
                assert_eq!(outcome.raw_mutations.len(), 7 + validator_writes);
            },
        );
    }
}

#[test]
fn selected_custody_late_raw_corruption_aborts_without_advancing_state() {
    const DELEGATOR: [u8; 20] = [0x52; 20];
    with_chain(
        "selected-custody-late-corruption",
        FinalChainBlockNumber::GENESIS,
        |chain| {
            let mut session = chain
                .begin_native_session(1.into(), FinalChainBlockNumber::GENESIS)
                .unwrap();
            let before = session.dpos_state.clone();
            let state = RawState::from_snapshot(&before, BTreeMap::new());
            state.set(
                DPOS_CONTRACT_ADDRESS,
                concrete_storage_key(&[&[0, 2], &VALIDATOR]),
                ConcreteRead::Present(vec![0xff]),
            );
            let request = custody_request(
                0,
                DELEGATOR,
                500,
                address_word_input(DPOS_DELEGATE_SELECTOR, VALIDATOR),
                DPOS_DELEGATE_GAS,
            );
            let quote = session.prepare(&request, &state).unwrap();

            assert!(matches!(
                session.invoke(&request, quote, &state),
                Err(FinalChainNativeSessionError::RawIntegrity(message))
                    if message == "validator rewards raw/domain facts disagree"
            ));
            assert_eq!(session.dpos_state, before);
            assert_eq!(state.reads.get(), 8);
            assert_eq!(
                session.prepare(&request, &state),
                Err(FinalChainNativeSessionError::Aborted)
            );
        },
    );
}
