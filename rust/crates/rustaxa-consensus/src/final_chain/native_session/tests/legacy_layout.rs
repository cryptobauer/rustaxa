use super::*;

#[test]
fn pre_magnolia_missing_claim_authenticates_raw_absence_and_isolates_failures() {
    const MISSING: [u8; 20] = [0x50; 20];
    with_chain_config(
        "pre-magnolia-missing-claim",
        FinalChainRewardsConfig {
            magnolia_period: 2.into(),
            cornus_period: FinalChainBlockNumber::MAX,
            fix_redelegate_block_num: FinalChainBlockNumber::GENESIS,
            aspen_part_two_period: FinalChainBlockNumber::MAX,
            cacti_period: FinalChainBlockNumber::MAX,
            ..Default::default()
        },
        |chain| {
            let mut request = custody_request(
                0,
                MISSING,
                0,
                address_word_input(DPOS_CLAIM_REWARDS_SELECTOR, VALIDATOR),
                DPOS_CLAIM_REWARDS_GAS,
            );
            request.depth = 0;
            let mut session = chain.begin_native_session(1.into(), 0.into()).unwrap();
            let before = session.dpos_state.clone();
            let state = RawState::from_snapshot(&before, BTreeMap::new());
            let rows_before = state.rows.borrow().clone();
            let quote = session.prepare(&request, &state).unwrap();
            assert_eq!(quote.required_gas.as_u64(), DPOS_CLAIM_REWARDS_GAS);
            let outcome = session.invoke(&request, quote, &state).unwrap();
            let FinalChainNativeInvocationResult::Completed(outcome) = outcome else {
                panic!("missing claim must complete with contract failure");
            };
            assert_eq!(
                outcome.status,
                FinalChainNativeStatus::ContractFailure {
                    error: "Delegation does not exist".to_owned(),
                }
            );
            assert_eq!(outcome.gas_used, quote.required_gas);
            assert!(outcome.output.is_empty() && outcome.logs.is_empty());
            assert!(outcome.raw_mutations.is_empty() && outcome.account_mutations.is_empty());
            assert_eq!(state.account_reads.get(), 0);
            assert_eq!(session.dpos_state, before);
            assert_eq!(*state.rows.borrow(), rows_before);
            assert!(
                state
                    .read_keys
                    .borrow()
                    .contains(&custody::delegation_key(VALIDATOR, MISSING))
            );

            for empty in [
                ConcreteRead::Absent,
                ConcreteRead::Tombstone,
                ConcreteRead::Present(Vec::new()),
            ] {
                let mut candidate = chain.begin_native_session(1.into(), 0.into()).unwrap();
                let before = candidate.dpos_state.clone();
                let state = RawState::from_snapshot(&before, BTreeMap::new());
                state.set(
                    DPOS_CONTRACT_ADDRESS,
                    custody::delegation_key(VALIDATOR, MISSING).0,
                    empty,
                );
                let rows_before = state.rows.borrow().clone();
                let quote = candidate.prepare(&request, &state).unwrap();
                let FinalChainNativeInvocationResult::Completed(outcome) =
                    candidate.invoke(&request, quote, &state).unwrap()
                else {
                    panic!("empty delegation must complete as a business failure");
                };
                assert_eq!(
                    outcome.status,
                    FinalChainNativeStatus::ContractFailure {
                        error: "Delegation does not exist".to_owned(),
                    }
                );
                assert_eq!(outcome.gas_used, quote.required_gas);
                assert!(outcome.output.is_empty() && outcome.logs.is_empty());
                assert!(outcome.raw_mutations.is_empty() && outcome.account_mutations.is_empty());
                assert_eq!(candidate.dpos_state, before);
                assert_eq!(*state.rows.borrow(), rows_before);
            }

            let mut incomplete = chain.begin_native_session(1.into(), 0.into()).unwrap();
            let state = RawState::from_snapshot(&incomplete.dpos_state, BTreeMap::new());
            let quote = incomplete.prepare(&request, &state).unwrap();
            incomplete.dpos_state.validator_row_authority =
                ValidatorRowAuthority::CompatibilityOnly;
            let before = incomplete.dpos_state.clone();
            let reads_before = state.reads.get();
            assert!(matches!(
                incomplete.invoke(&request, quote, &state),
                Err(FinalChainNativeSessionError::ClaimsScopeUnsupported)
            ));
            assert_eq!(incomplete.dpos_state, before);
            assert_eq!(state.reads.get(), reads_before);

            let mut inconsistent = chain.begin_native_session(1.into(), 0.into()).unwrap();
            let state = RawState::from_snapshot(&inconsistent.dpos_state, BTreeMap::new());
            state.set(
                DPOS_CONTRACT_ADDRESS,
                custody::delegation_key(VALIDATOR, MISSING).0,
                ConcreteRead::Present(vec![1]),
            );
            let before = inconsistent.dpos_state.clone();
            let rows_before = state.rows.borrow().clone();
            let quote = inconsistent.prepare(&request, &state).unwrap();
            assert!(matches!(
                inconsistent.invoke(&request, quote, &state),
                Err(FinalChainNativeSessionError::RawIntegrity(_))
            ));
            assert_eq!(inconsistent.dpos_state, before);
            assert_eq!(*state.rows.borrow(), rows_before);
            assert!(matches!(
                inconsistent.invoke(&request, quote, &state),
                Err(FinalChainNativeSessionError::Aborted)
            ));

            let mut fault = chain.begin_native_session(1.into(), 0.into()).unwrap();
            let state = RawState::erroring();
            let before = fault.dpos_state.clone();
            let quote = fault.prepare(&request, &state).unwrap();
            assert_eq!(
                fault.invoke(&request, quote, &state),
                Err(FinalChainNativeSessionError::StateRead(
                    FinalChainNativeStateReadError::Invariant(
                        "reader must not run on this path".to_owned()
                    )
                ))
            );
            assert_eq!(fault.dpos_state, before);
            assert!(matches!(
                fault.invoke(&request, quote, &state),
                Err(FinalChainNativeSessionError::Aborted)
            ));
        },
    );
}

#[test]
fn pre_magnolia_delegate_requires_exact_owned_legacy_rows_and_isolates_read_faults() {
    const DELEGATOR: [u8; 20] = [0x50; 20];
    with_chain_config(
        "pre-magnolia-owned-delegate",
        FinalChainRewardsConfig {
            magnolia_period: 2.into(),
            cornus_period: FinalChainBlockNumber::MAX,
            aspen_part_two_period: FinalChainBlockNumber::MAX,
            cacti_period: FinalChainBlockNumber::MAX,
            ..Default::default()
        },
        |chain| {
            let accounts = BTreeMap::from([
                (
                    DPOS_CONTRACT_ADDRESS,
                    FinalChainNativeAccount {
                        exists: true,
                        nonce: FinalChainNonce::from_u64(1),
                        balance: BigInt::from(1_000_500_u64),
                    },
                ),
                (
                    DELEGATOR,
                    FinalChainNativeAccount {
                        exists: true,
                        nonce: FinalChainNonce::zero(),
                        balance: BigInt::from(1_000_u64),
                    },
                ),
            ]);
            let mut req = custody_request(
                0,
                DELEGATOR,
                500,
                address_word_input(DPOS_DELEGATE_SELECTOR, VALIDATOR),
                100_000,
            );
            // This signed warmup is top-level; the common helper models nesting.
            req.depth = 0;
            let parent_before = chain.dpos_snapshot_at_finalized_block(0.into()).unwrap();
            let mut baseline = chain.begin_native_session(1.into(), 0.into()).unwrap();
            let before = baseline.dpos_state.clone();
            assert!(before.has_complete_validator_shapes());
            assert_eq!(
                checked_validator_row_shape(&before, VALIDATOR).unwrap(),
                Some(ValidatorRowShape::LegacyV1)
            );
            let raw = RawState::from_snapshot(&before, accounts.clone());
            let outcome = invoke_custody(&mut baseline, &raw, &req);
            assert_eq!(outcome.status, FinalChainNativeStatus::Success);
            assert_eq!(
                baseline.dpos_state.delegations[&VALIDATOR][&DELEGATOR].as_u256(),
                U256::from(500)
            );
            assert_eq!(
                checked_validator_row_shape(&baseline.dpos_state, VALIDATOR).unwrap(),
                Some(ValidatorRowShape::LegacyV1)
            );
            assert!(baseline.dpos_state.retained_undelegation_counts.is_empty());
            let key = ConcreteStorageKey(VALIDATOR_KEY);
            let rows = outcome
                .raw_mutations
                .iter()
                .filter(|row| row.key == key)
                .collect::<Vec<_>>();
            assert_eq!(rows.len(), 1);
            let FinalChainNativeRawOperation::Put(value) = &rows[0].operation else {
                panic!("delegate validator write")
            };
            assert_eq!(rlp::Rlp::new(value.as_bytes()).item_count().unwrap(), 4);
            assert!(
                outcome.account_mutations.is_empty(),
                "frame owns payable value"
            );
            let expected = baseline.dpos_state.clone();
            for mode in 0..4 {
                let mut session = chain.begin_native_session(1.into(), 0.into()).unwrap();
                let mut raw = RawState::from_snapshot(&before, accounts.clone());
                match mode {
                    0 => raw.set(DPOS_CONTRACT_ADDRESS, VALIDATOR_KEY, ConcreteRead::Absent),
                    1 => raw.set(
                        DPOS_CONTRACT_ADDRESS,
                        VALIDATOR_KEY,
                        ConcreteRead::Present(vec![0xff]),
                    ),
                    2 => {
                        let mut wrong = rlp::RlpStream::new_list(2);
                        wrong.append_raw(&LEGACY_VALIDATOR_100, 1).append(&0_u16);
                        raw.set(
                            DPOS_CONTRACT_ADDRESS,
                            VALIDATOR_KEY,
                            ConcreteRead::Present(wrong.out().to_vec()),
                        );
                    }
                    _ => raw.fail_reads = true,
                }
                let rows = raw.rows.borrow().clone();
                let quote = session.prepare(&req, &raw).unwrap();
                let error = session.invoke(&req, quote, &raw).unwrap_err();
                assert!(
                    if mode == 3 {
                        matches!(error, FinalChainNativeSessionError::StateRead(_))
                    } else {
                        matches!(error, FinalChainNativeSessionError::RawIntegrity(_))
                    },
                    "{error:?}"
                );
                assert!(session.aborted);
                assert_eq!(session.dpos_state, before);
                assert_eq!(session.next_sequence, 0);
                assert_eq!(*raw.rows.borrow(), rows);
                assert_eq!(raw.accounts, accounts);
                let mut retry = chain.begin_native_session(1.into(), 0.into()).unwrap();
                let fresh = RawState::from_snapshot(&before, accounts.clone());
                assert_eq!(invoke_custody(&mut retry, &fresh, &req), outcome);
                assert_eq!(retry.dpos_state, expected);
            }
            assert_eq!(
                chain.last_block_number_typed().unwrap(),
                FinalChainBlockNumber::GENESIS
            );
            assert_eq!(
                chain.dpos_snapshot_at_finalized_block(0.into()).unwrap(),
                parent_before
            );
        },
    );
}

#[test]
fn general_sessions_reject_pre_magnolia_without_shape_authority() {
    with_chain_config(
        "native-pre-magnolia-scope",
        FinalChainRewardsConfig {
            magnolia_period: 2.into(),
            cornus_period: 3.into(),
            ..Default::default()
        },
        |chain| {
            // Model an existing old-schema snapshot with no row-shape authority.
            chain
                .dpos_snapshots
                .lock()
                .unwrap()
                .get_mut(&FinalChainBlockNumber::GENESIS)
                .unwrap()
                .validator_row_authority = ValidatorRowAuthority::CompatibilityOnly;
            assert!(matches!(
                chain.begin_native_session(1.into(), FinalChainBlockNumber::GENESIS),
                Err(FinalChainNativeSessionError::PreMagnoliaUnsupported)
            ));
            assert!(matches!(
                chain.begin_native_simulation(FinalChainBlockNumber::GENESIS),
                Err(FinalChainNativeSessionError::PreMagnoliaUnsupported)
            ));
            assert!(matches!(
                chain.begin_native_trace(0.into(), 1.into()),
                Err(FinalChainNativeSessionError::PreMagnoliaUnsupported)
            ));
        },
    );
}

#[test]
fn general_trace_preserves_legacy_scope_without_magnolia() {
    with_chain_config(
        "trace-legacy-scope-without-magnolia",
        FinalChainRewardsConfig {
            magnolia_period: FinalChainBlockNumber::MAX,
            cornus_period: FinalChainBlockNumber::GENESIS,
            phalaenopsis_period: FinalChainBlockNumber::GENESIS,
            cacti_period: FinalChainBlockNumber::GENESIS,
            aspen_part_two_period: FinalChainBlockNumber::GENESIS,
            // The helper allocates 10,000 stake at genesis. Activating
            // Aspen also requires a nonzero maximum covering that supply.
            aspen_max_supply: U256::from(20_000).into(),
            fix_redelegate_block_num: FinalChainBlockNumber::GENESIS,
            ..Default::default()
        },
        |chain| {
            let mut trace = chain.begin_native_trace(0.into(), 1.into()).unwrap();
            let before = trace.session.dpos_state.clone();
            let state = RawState::from_snapshot(&before, BTreeMap::new());
            let req = custody_request(
                0,
                VALIDATOR,
                7,
                DPOS_PHALA_ESCROW_TRANSFER_SELECTOR.to_vec(),
                1000,
            );
            let quote = trace.prepare(&req, &state).unwrap();
            assert_eq!(quote.required_gas.as_u64(), 1000);
            let outcome = completed(trace.invoke(&req, quote, &state).unwrap());
            assert_eq!(outcome.status, FinalChainNativeStatus::Success);
            assert!(outcome.raw_mutations.is_empty());
            assert!(outcome.account_mutations.is_empty());
            assert!(outcome.logs.is_empty());
            assert_eq!(trace.session.dpos_state, before);
        },
    );
}
