use super::*;

#[test]
fn selected_v1_custody_preserves_queue_errors_and_full_width_accounts() {
    with_chain_ficus(
        "selected-v1-custody",
        FinalChainBlockNumber::GENESIS,
        |chain| {
            let mut session = chain
                .begin_native_session(1.into(), FinalChainBlockNumber::GENESIS)
                .unwrap();
            let wide_contract = (BigInt::from(1_u8) << 300_usize) + BigInt::from(10_000_u64);
            let wide_nonce = FinalChainNonce::from_bytes(&[0xff; 33]).unwrap();
            let initial_delegator = -((BigInt::from(1_u8) << 280_usize) + BigInt::from(7_u8));
            let state = RawState::from_snapshot(
                &session.dpos_state,
                BTreeMap::from([
                    (
                        DPOS_CONTRACT_ADDRESS,
                        FinalChainNativeAccount {
                            exists: true,
                            nonce: FinalChainNonce::zero(),
                            balance: wide_contract.clone(),
                        },
                    ),
                    (
                        VALIDATOR,
                        FinalChainNativeAccount {
                            exists: true,
                            nonce: wide_nonce,
                            balance: initial_delegator.clone(),
                        },
                    ),
                ]),
            );

            let undelegate = custody_request(
                0,
                VALIDATOR,
                0,
                address_amount_input(DPOS_UNDELEGATE_SELECTOR, VALIDATOR, U256::from(500)),
                DPOS_UNDELEGATE_GAS,
            );
            let outcome = invoke_custody(&mut session, &state, &undelegate);
            assert_eq!(outcome.status, FinalChainNativeStatus::Success);
            assert!(outcome.output.is_empty());
            assert!(outcome.account_mutations.is_empty());
            let queue_key =
                ConcreteStorageKey(concrete_storage_key(&[&[3, 0], &VALIDATOR, &VALIDATOR]));
            let queue = outcome
                .raw_mutations
                .iter()
                .find(|mutation| mutation.key == queue_key)
                .expect("V1 undelegation object write is present");
            assert!(matches!(
                &queue.operation,
                FinalChainNativeRawOperation::Put(value)
                    if value.as_bytes() == [0xc4, 0x82, 0x01, 0xf4, 0x01]
            ));
            assert_eq!(
                outcome.raw_mutations[outcome.raw_mutations.len() - 4..]
                    .iter()
                    .map(|mutation| mutation.key)
                    .collect::<Vec<_>>(),
                vec![
                    queue_key,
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
                    ConcreteStorageKey(concrete_storage_key(&[&[3, 1], &VALIDATOR, &[1],])),
                ]
            );
            apply_raw_mutations(&state, &outcome);

            let duplicate = custody_request(
                1,
                VALIDATOR,
                0,
                address_amount_input(DPOS_UNDELEGATE_SELECTOR, VALIDATOR, U256::from(1)),
                DPOS_UNDELEGATE_GAS,
            );
            let duplicate = invoke_custody(&mut session, &state, &duplicate);
            assert_eq!(
                duplicate.status,
                FinalChainNativeStatus::ContractFailure {
                    error: "Undelegation already exist".to_owned(),
                }
            );
            assert!(duplicate.account_mutations.is_empty());
            assert!(duplicate.raw_mutations.is_empty());
            assert!(duplicate.logs.is_empty());

            let confirm = custody_request(
                2,
                VALIDATOR,
                0,
                address_word_input(DPOS_CONFIRM_UNDELEGATE_SELECTOR, VALIDATOR),
                DPOS_DEFAULT_METHOD_GAS,
            );
            let confirmed = invoke_custody(&mut session, &state, &confirm);
            assert_eq!(confirmed.status, FinalChainNativeStatus::Success);
            assert_eq!(confirmed.raw_mutations[0].key, queue_key);
            assert_eq!(
                confirmed.account_mutations,
                vec![
                    FinalChainNativeOrdinaryMutation::BalanceReplace {
                        address: DPOS_CONTRACT_ADDRESS,
                        expected_exists: true,
                        expected: wide_contract.clone(),
                        replacement: &wide_contract - BigInt::from(500_u64),
                    },
                    FinalChainNativeOrdinaryMutation::BalanceReplace {
                        address: VALIDATOR,
                        expected_exists: true,
                        expected: initial_delegator.clone(),
                        replacement: &initial_delegator + BigInt::from(500_u64),
                    },
                ]
            );
            assert_eq!(confirmed.raw_mutations.len(), 5);
            assert_eq!(confirmed.logs.len(), 1);

            let missing = custody_request(
                3,
                VALIDATOR,
                0,
                address_word_input(DPOS_CONFIRM_UNDELEGATE_SELECTOR, VALIDATOR),
                DPOS_DEFAULT_METHOD_GAS,
            );
            let missing = invoke_custody(&mut session, &state, &missing);
            assert_eq!(
                missing.status,
                FinalChainNativeStatus::ContractFailure {
                    error: "Undelegation does not exist".to_owned(),
                }
            );
            assert!(missing.account_mutations.is_empty());
            assert!(missing.raw_mutations.is_empty());
            assert!(missing.logs.is_empty());
        },
    );
}

#[test]
fn selected_v1_locked_confirmation_has_no_effects() {
    with_chain_config_and_ficus(
        "selected-v1-locked",
        FinalChainRewardsConfig {
            magnolia_period: FinalChainBlockNumber::GENESIS,
            cornus_period: FinalChainBlockNumber::GENESIS,
            fix_redelegate_block_num: FinalChainBlockNumber::GENESIS,
            cornus_delegation_locking_period: 2,
            cacti_period: FinalChainBlockNumber::MAX,
            ..Default::default()
        },
        FinalChainBlockNumber::GENESIS,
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
            let undelegate = custody_request(
                0,
                VALIDATOR,
                0,
                address_amount_input(DPOS_UNDELEGATE_SELECTOR, VALIDATOR, U256::from(500)),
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
            assert_eq!(
                confirmed.status,
                FinalChainNativeStatus::ContractFailure {
                    error: "Undelegation is not yet ready to be withdrawn".to_owned(),
                }
            );
            assert!(confirmed.account_mutations.is_empty());
            assert!(confirmed.raw_mutations.is_empty());
            assert!(confirmed.logs.is_empty());
            assert_eq!(state.account_reads.get(), 0);
        },
    );
}

#[test]
fn selected_v1_confirmation_preserves_recipient_state_read_error() {
    with_chain_ficus(
        "selected-v1-recipient-read-error",
        FinalChainBlockNumber::GENESIS,
        |chain| {
            let mut session = chain
                .begin_native_session(1.into(), FinalChainBlockNumber::GENESIS)
                .unwrap();
            let initial = RawState::from_snapshot(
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
            let undelegate = custody_request(
                0,
                VALIDATOR,
                0,
                address_amount_input(DPOS_UNDELEGATE_SELECTOR, VALIDATOR, U256::from(500)),
                DPOS_UNDELEGATE_GAS,
            );
            assert_eq!(
                invoke_custody(&mut session, &initial, &undelegate).status,
                FinalChainNativeStatus::Success
            );

            let missing_recipient = RawState::from_snapshot(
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
            let confirm = custody_request(
                1,
                VALIDATOR,
                0,
                address_word_input(DPOS_CONFIRM_UNDELEGATE_SELECTOR, VALIDATOR),
                DPOS_DEFAULT_METHOD_GAS,
            );
            let quote = session.prepare(&confirm, &missing_recipient).unwrap();
            assert_eq!(
                session
                    .invoke(&confirm, quote, &missing_recipient)
                    .unwrap_err(),
                FinalChainNativeSessionError::StateRead(FinalChainNativeStateReadError::Invariant(
                    format!("fixture account is unavailable: {VALIDATOR:?}")
                ))
            );
            assert_eq!(missing_recipient.account_reads.get(), 2);
        },
    );
}

#[test]
fn selected_cancellation_skips_zero_reward_account_reads() {
    with_chain_ficus(
        "selected-cancel-full-width",
        FinalChainBlockNumber::GENESIS,
        |chain| {
            let mut session = chain
                .begin_native_session(1.into(), FinalChainBlockNumber::GENESIS)
                .unwrap();
            let wide_balance = (BigInt::from(1_u8) << 300_usize) + BigInt::from(10_000_u64);
            let wide_nonce = FinalChainNonce::from_bytes(&[0xff; 33]).unwrap();
            let state = RawState::from_snapshot(
                &session.dpos_state,
                BTreeMap::from([(
                    DPOS_CONTRACT_ADDRESS,
                    FinalChainNativeAccount {
                        exists: true,
                        nonce: wide_nonce,
                        balance: wide_balance,
                    },
                )]),
            );
            let undelegate = custody_request(
                0,
                VALIDATOR,
                0,
                address_amount_input(DPOS_UNDELEGATE_SELECTOR, VALIDATOR, U256::from(500)),
                DPOS_UNDELEGATE_GAS,
            );
            let outcome = invoke_custody(&mut session, &state, &undelegate);
            assert_eq!(outcome.status, FinalChainNativeStatus::Success);
            apply_raw_mutations(&state, &outcome);
            let reads_before_cancel = state.account_reads.get();

            let cancel = custody_request(
                1,
                VALIDATOR,
                0,
                address_word_input(DPOS_CANCEL_UNDELEGATE_SELECTOR, VALIDATOR),
                DPOS_UNDELEGATE_GAS,
            );
            let canceled = invoke_custody(&mut session, &state, &cancel);
            assert_eq!(canceled.status, FinalChainNativeStatus::Success);
            assert!(canceled.account_mutations.is_empty());
            assert_eq!(state.account_reads.get(), reads_before_cancel);
        },
    );

    with_chain_ficus(
        "selected-cancel-read-error",
        FinalChainBlockNumber::GENESIS,
        |chain| {
            let mut session = chain
                .begin_native_session(1.into(), FinalChainBlockNumber::GENESIS)
                .unwrap();
            let initial = RawState::from_snapshot(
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
            let undelegate = custody_request(
                0,
                VALIDATOR,
                0,
                address_amount_input(DPOS_UNDELEGATE_SELECTOR, VALIDATOR, U256::from(500)),
                DPOS_UNDELEGATE_GAS,
            );
            assert_eq!(
                invoke_custody(&mut session, &initial, &undelegate).status,
                FinalChainNativeStatus::Success
            );

            let missing_account = RawState::from_snapshot(&session.dpos_state, BTreeMap::new());
            let cancel = custody_request(
                1,
                VALIDATOR,
                0,
                address_word_input(DPOS_CANCEL_UNDELEGATE_SELECTOR, VALIDATOR),
                DPOS_UNDELEGATE_GAS,
            );
            let canceled = invoke_custody(&mut session, &missing_account, &cancel);
            assert_eq!(canceled.status, FinalChainNativeStatus::Success);
            assert!(canceled.account_mutations.is_empty());
            assert_eq!(missing_account.account_reads.get(), 0);
        },
    );
}
