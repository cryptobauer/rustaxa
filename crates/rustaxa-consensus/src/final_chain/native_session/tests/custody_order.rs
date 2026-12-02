use super::*;

#[test]
fn selected_custody_reuses_kernels_and_preserves_raw_operation_order() {
    const DELEGATOR: [u8; 20] = [0x50; 20];
    with_chain_ficus(
        "selected-custody",
        FinalChainBlockNumber::GENESIS,
        |chain| {
            let mut session = chain
                .begin_native_session(1.into(), FinalChainBlockNumber::GENESIS)
                .unwrap();
            let wide = (BigInt::from(1_u8) << 300_usize) + BigInt::from(10_000_u64);
            let state = RawState::from_snapshot(
                &session.dpos_state,
                BTreeMap::from([
                    (
                        DPOS_CONTRACT_ADDRESS,
                        FinalChainNativeAccount {
                            exists: true,
                            nonce: FinalChainNonce::zero(),
                            balance: wide.clone(),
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
            // Untouched Magnolia-era validators may still retain the legacy
            // four-field row until this custody mutation rewrites them.
            state.set(
                DPOS_CONTRACT_ADDRESS,
                concrete_storage_key(&[&[0, 0], &VALIDATOR]),
                ConcreteRead::Present(LEGACY_VALIDATOR_100.to_vec()),
            );

            let delegate = custody_request(
                0,
                DELEGATOR,
                500,
                address_word_input(DPOS_DELEGATE_SELECTOR, VALIDATOR),
                40_000,
            );
            let quote = session.prepare(&delegate, &state).unwrap();
            assert_eq!(quote.required_gas, 40_000.into());
            let delegated = completed(session.invoke(&delegate, quote, &state).unwrap());
            assert_eq!(delegated.status, FinalChainNativeStatus::Success);
            assert!(delegated.account_mutations.is_empty());
            assert_eq!(state.account_reads.get(), 0);
            assert_eq!(delegated.raw_mutations.len(), 8);
            let delegate_keys = delegated
                .raw_mutations
                .iter()
                .map(|mutation| mutation.key)
                .collect::<Vec<_>>();
            assert_eq!(
                delegate_keys,
                vec![
                    ConcreteStorageKey(concrete_storage_key(&[&[1], &VALIDATOR, &[]])),
                    ConcreteStorageKey(concrete_storage_key(&[&[2, 0], &VALIDATOR, &DELEGATOR,])),
                    ConcreteStorageKey(concrete_storage_key(&[
                        &[2, 1],
                        &DELEGATOR,
                        &[2],
                        &1_u32.to_le_bytes(),
                    ])),
                    ConcreteStorageKey(concrete_storage_key(&[
                        &[2, 1],
                        &DELEGATOR,
                        &[2],
                        &VALIDATOR,
                    ])),
                    ConcreteStorageKey(concrete_storage_key(&[&[2, 1], &DELEGATOR, &[1]])),
                    ConcreteStorageKey(concrete_storage_key(&[&[1], &VALIDATOR, &[1]])),
                    ConcreteStorageKey(concrete_storage_key(&[&[0, 0], &VALIDATOR])),
                    ConcreteStorageKey(concrete_storage_key(&[&[0, 2], &VALIDATOR])),
                ]
            );
            for mutation in &delegated.raw_mutations {
                state.apply(mutation);
            }

            let undelegate = custody_request(
                1,
                DELEGATOR,
                0,
                address_amount_input(DPOS_UNDELEGATE_V2_SELECTOR, VALIDATOR, U256::from(500)),
                60_000,
            );
            let quote = session.prepare(&undelegate, &state).unwrap();
            let undelegated = completed(session.invoke(&undelegate, quote, &state).unwrap());
            assert_eq!(undelegated.status, FinalChainNativeStatus::Success);
            assert_eq!(undelegated.output, abi_word_from_u64(1));
            assert!(undelegated.account_mutations.is_empty());
            assert_eq!(state.account_reads.get(), 0);
            assert_eq!(undelegated.raw_mutations.len(), 16);
            assert_eq!(
                undelegated.raw_mutations[0].key,
                undelegated.raw_mutations[5].key
            );
            let object = undelegated
                .raw_mutations
                .iter()
                .find(|mutation| {
                    mutation.key
                        == ConcreteStorageKey(concrete_storage_key(&[
                            &[3, 0],
                            &DELEGATOR,
                            &VALIDATOR,
                            &1_u64.to_le_bytes(),
                        ]))
                })
                .expect("V2 object write is present");
            assert_eq!(
                object.operation,
                FinalChainNativeRawOperation::Put(
                    FinalChainNativeRawValue::new(vec![0xc6, 0xc4, 0x82, 0x01, 0xf4, 0x01, 0x01])
                        .unwrap()
                )
            );
            for mutation in &undelegated.raw_mutations {
                state.apply(mutation);
            }

            let confirm = custody_request(
                2,
                DELEGATOR,
                0,
                address_id_input(DPOS_CONFIRM_UNDELEGATE_V2_SELECTOR, VALIDATOR, 1),
                20_000,
            );
            let quote = session.prepare(&confirm, &state).unwrap();
            let confirmed = completed(session.invoke(&confirm, quote, &state).unwrap());
            assert_eq!(confirmed.status, FinalChainNativeStatus::Success);
            assert_eq!(confirmed.raw_mutations.len(), 8);
            assert_eq!(state.account_reads.get(), 2);
            assert_eq!(
                confirmed.account_mutations,
                vec![
                    FinalChainNativeOrdinaryMutation::BalanceReplace {
                        address: DPOS_CONTRACT_ADDRESS,
                        expected_exists: true,
                        expected: wide.clone(),
                        replacement: &wide - BigInt::from(500_u64),
                    },
                    FinalChainNativeOrdinaryMutation::BalanceReplace {
                        address: DELEGATOR,
                        expected_exists: false,
                        expected: BigInt::default(),
                        replacement: BigInt::from(500_u64),
                    },
                ]
            );
            assert!(
                confirmed.raw_mutations[..7]
                    .iter()
                    .all(
                        |mutation| mutation.operation == FinalChainNativeRawOperation::Delete
                            || matches!(
                                &mutation.operation,
                                FinalChainNativeRawOperation::Put(value)
                                    if value.as_bytes() == [0, 0, 0, 0]
                            )
                    )
            );
        },
    );
}

#[test]
fn selected_custody_preserves_existing_partial_and_v2_swap_remove_order() {
    const DELEGATOR: [u8; 20] = [0x51; 20];
    with_chain_ficus(
        "selected-custody-existing-partial",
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
                        DELEGATOR,
                        FinalChainNativeAccount {
                            exists: false,
                            nonce: FinalChainNonce::zero(),
                            balance: BigInt::default(),
                        },
                    ),
                ]),
            );

            let first_delegate = custody_request(
                0,
                DELEGATOR,
                1_000,
                address_word_input(DPOS_DELEGATE_SELECTOR, VALIDATOR),
                DPOS_DELEGATE_GAS,
            );
            let outcome = invoke_custody(&mut session, &state, &first_delegate);
            apply_raw_mutations(&state, &outcome);

            let existing_delegate = custody_request(
                1,
                DELEGATOR,
                500,
                address_word_input(DPOS_DELEGATE_SELECTOR, VALIDATOR),
                DPOS_DELEGATE_GAS,
            );
            let outcome = invoke_custody(&mut session, &state, &existing_delegate);
            assert_eq!(outcome.status, FinalChainNativeStatus::Success);
            assert_eq!(outcome.raw_mutations.len(), 5);
            let current_node = ConcreteStorageKey(concrete_storage_key(&[
                &[1],
                &VALIDATOR,
                &concrete_bigint_u64_bytes(1),
            ]));
            let delegation =
                ConcreteStorageKey(concrete_storage_key(&[&[2, 0], &VALIDATOR, &DELEGATOR]));
            assert_eq!(
                outcome
                    .raw_mutations
                    .iter()
                    .map(|mutation| mutation.key)
                    .collect::<Vec<_>>(),
                vec![
                    current_node,
                    delegation,
                    current_node,
                    ConcreteStorageKey(concrete_storage_key(&[&[0, 0], &VALIDATOR])),
                    ConcreteStorageKey(concrete_storage_key(&[&[0, 2], &VALIDATOR])),
                ]
            );
            apply_raw_mutations(&state, &outcome);

            let first_undelegate = custody_request(
                2,
                DELEGATOR,
                0,
                address_amount_input(DPOS_UNDELEGATE_V2_SELECTOR, VALIDATOR, U256::from(300)),
                DPOS_UNDELEGATE_GAS,
            );
            let outcome = invoke_custody(&mut session, &state, &first_undelegate);
            assert_eq!(outcome.status, FinalChainNativeStatus::Success);
            assert_eq!(outcome.raw_mutations.len(), 13);
            assert_eq!(outcome.raw_mutations[0].key, current_node);
            assert_eq!(outcome.raw_mutations[1].key, delegation);
            assert_eq!(outcome.raw_mutations[2].key, current_node);
            assert!(matches!(
                &outcome.raw_mutations[1].operation,
                FinalChainNativeRawOperation::Put(value)
                    if value.as_bytes() == [0xc4, 0x82, 0x04, 0xb0, 0x01]
            ));
            apply_raw_mutations(&state, &outcome);

            let second_undelegate = custody_request(
                3,
                DELEGATOR,
                0,
                address_amount_input(DPOS_UNDELEGATE_V2_SELECTOR, VALIDATOR, U256::from(200)),
                DPOS_UNDELEGATE_GAS,
            );
            let outcome = invoke_custody(&mut session, &state, &second_undelegate);
            assert_eq!(outcome.status, FinalChainNativeStatus::Success);
            assert_eq!(outcome.raw_mutations.len(), 10);
            apply_raw_mutations(&state, &outcome);

            let confirm_first = custody_request(
                4,
                DELEGATOR,
                0,
                address_id_input(DPOS_CONFIRM_UNDELEGATE_V2_SELECTOR, VALIDATOR, 1),
                DPOS_SET_COMMISSION_GAS,
            );
            let outcome = invoke_custody(&mut session, &state, &confirm_first);
            assert_eq!(outcome.status, FinalChainNativeStatus::Success);
            assert_eq!(outcome.raw_mutations.len(), 7);
            let ids_prefix = [&[3, 3][..], &DELEGATOR, &VALIDATOR].concat();
            assert_eq!(
                outcome
                    .raw_mutations
                    .iter()
                    .map(|mutation| mutation.key)
                    .collect::<Vec<_>>(),
                vec![
                    ConcreteStorageKey(concrete_storage_key(&[
                        &[3, 0],
                        &DELEGATOR,
                        &VALIDATOR,
                        &1_u64.to_le_bytes(),
                    ])),
                    ConcreteStorageKey(concrete_storage_key(&[
                        &ids_prefix,
                        &[2],
                        &2_u64.to_le_bytes(),
                    ])),
                    ConcreteStorageKey(concrete_storage_key(&[
                        &ids_prefix,
                        &[2],
                        &1_u32.to_le_bytes(),
                    ])),
                    ConcreteStorageKey(concrete_storage_key(&[
                        &ids_prefix,
                        &[2],
                        &1_u64.to_le_bytes(),
                    ])),
                    ConcreteStorageKey(concrete_storage_key(&[
                        &ids_prefix,
                        &[2],
                        &2_u32.to_le_bytes(),
                    ])),
                    ConcreteStorageKey(concrete_storage_key(&[&ids_prefix, &[1]])),
                    ConcreteStorageKey(concrete_storage_key(&[&[0, 0], &VALIDATOR])),
                ]
            );
            assert!(matches!(
                &outcome.raw_mutations[1].operation,
                FinalChainNativeRawOperation::Put(value)
                    if value.as_bytes() == 1_u32.to_le_bytes()
            ));
            assert!(matches!(
                &outcome.raw_mutations[2].operation,
                FinalChainNativeRawOperation::Put(value)
                    if value.as_bytes() == 2_u64.to_le_bytes()
            ));
            assert_eq!(
                outcome.raw_mutations[3].operation,
                FinalChainNativeRawOperation::Delete
            );
            assert_eq!(
                outcome.raw_mutations[4].operation,
                FinalChainNativeRawOperation::Delete
            );
            assert!(matches!(
                &outcome.raw_mutations[5].operation,
                FinalChainNativeRawOperation::Put(value)
                    if value.as_bytes() == 1_u32.to_le_bytes()
            ));
        },
    );
}

#[test]
fn custody_business_preflight_precedes_lazy_account_and_raw_reads() {
    with_chain(
        "custody-preflight",
        FinalChainBlockNumber::GENESIS,
        |chain| {
            let mut session = chain
                .begin_native_session(1.into(), FinalChainBlockNumber::GENESIS)
                .unwrap();
            let state = RawState::erroring();
            let request = custody_request(
                0,
                [0x44; 20],
                500,
                address_word_input(DPOS_DELEGATE_SELECTOR, [0x99; 20]),
                40_000,
            );

            let quote = session.prepare(&request, &state).unwrap();
            let outcome = completed(session.invoke(&request, quote, &state).unwrap());

            assert_eq!(
                outcome.status,
                FinalChainNativeStatus::ContractFailure {
                    error: DposContractError::NonExistentValidator
                        .legacy_message()
                        .to_owned(),
                }
            );
            assert!(outcome.account_mutations.is_empty());
            assert!(outcome.raw_mutations.is_empty());
            assert_eq!(state.account_reads.get(), 0);
            assert_eq!(state.reads.get(), 0);
        },
    );
}
