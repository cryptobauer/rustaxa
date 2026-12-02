use super::*;

#[test]
fn real_kernel_matches_public_set_commission_fixture_and_survives_ordinary_rollback() {
    with_chain("fixture", FinalChainBlockNumber::GENESIS, |final_chain| {
        let state = RawState::fixture();
        let mut session = final_chain
            .begin_native_session(1.into(), FinalChainBlockNumber::GENESIS)
            .unwrap();
        let first = request(0, OWNER, 200, 79_000);
        let quote = session.prepare(&first, &state).unwrap();
        assert_eq!(quote.required_gas, 20_000.into());
        assert_eq!(state.reads.get(), 2);
        let outcome = completed(session.invoke(&first, quote, &state).unwrap());
        assert_eq!(outcome.status, FinalChainNativeStatus::Success);
        assert_eq!(outcome.gas_used, 20_000.into());
        assert!(outcome.output.is_empty());
        assert_eq!(outcome.raw_mutations.len(), 1);
        let mutation = &outcome.raw_mutations[0];
        assert_eq!(mutation.address, DPOS_CONTRACT_ADDRESS);
        assert_eq!(mutation.key, ConcreteStorageKey(VALIDATOR_KEY));
        assert_eq!(
            mutation.expected,
            ConcreteRead::Present(LEGACY_VALIDATOR_100.to_vec())
        );
        assert_eq!(
            mutation.operation,
            FinalChainNativeRawOperation::Put(
                FinalChainNativeRawValue::new(EXTENDED_VALIDATOR_200.to_vec()).unwrap()
            )
        );
        assert_eq!(outcome.logs.len(), 1);
        assert_eq!(
            outcome.logs[0],
            FinalChainCallLog {
                address: DPOS_CONTRACT_ADDRESS,
                topics: vec![DPOS_COMMISSION_SET_TOPIC, address_topic(VALIDATOR)],
                data: abi_word_from_u64(200).to_vec(),
            }
        );

        // The outer frame may discard the returned log, but its raw lane
        // applies the put and the session's semantic DPoS state stays live.
        state.apply(mutation);
        let mut second = request(1, OWNER, 300, 20_000);
        second.kind = FinalChainNativeCallKind::StaticCall;
        second.is_static = true;
        let second_quote = session.prepare(&second, &state).unwrap();
        let second_outcome = completed(session.invoke(&second, second_quote, &state).unwrap());
        assert_eq!(second_outcome.status, FinalChainNativeStatus::Success);
        assert_eq!(second_outcome.raw_mutations.len(), 1);
        assert_eq!(
            second_outcome.raw_mutations[0].expected,
            ConcreteRead::Present(EXTENDED_VALIDATOR_200.to_vec())
        );

        state.apply(&second_outcome.raw_mutations[0]);
        let overflow = request(2, OWNER, 10_001, 20_000);
        let overflow_quote = session.prepare(&overflow, &state).unwrap();
        let overflow_outcome =
            completed(session.invoke(&overflow, overflow_quote, &state).unwrap());
        assert_eq!(
            overflow_outcome.status,
            FinalChainNativeStatus::ContractFailure {
                error: "Commission is bigger than maximum value".to_owned(),
            }
        );
        assert_eq!(overflow_outcome.gas_used, 20_000.into());
        assert!(overflow_outcome.raw_mutations.is_empty());
        assert!(overflow_outcome.logs.is_empty());

        let wrong_owner = request(3, WRONG_OWNER, 400, 20_000);
        let wrong_owner_quote = session.prepare(&wrong_owner, &state).unwrap();
        let wrong_owner_outcome = completed(
            session
                .invoke(&wrong_owner, wrong_owner_quote, &state)
                .unwrap(),
        );
        assert_eq!(
            wrong_owner_outcome.status,
            FinalChainNativeStatus::ContractFailure {
                error: "This account is not owner of specified validator".to_owned(),
            }
        );
        assert!(wrong_owner_outcome.raw_mutations.is_empty());
        assert!(wrong_owner_outcome.logs.is_empty());
    });
}

#[test]
fn pre_magnolia_uses_legacy_rows_and_rejects_extended_input() {
    with_chain_config(
        "pre-magnolia",
        FinalChainRewardsConfig {
            magnolia_period: FinalChainBlockNumber::new(2),
            cornus_period: FinalChainBlockNumber::GENESIS,
            fix_redelegate_block_num: FinalChainBlockNumber::GENESIS,
            aspen_part_two_period: FinalChainBlockNumber::MAX,
            cacti_period: FinalChainBlockNumber::MAX,
            ..Default::default()
        },
        |final_chain| {
            let state = RawState::fixture();
            let mut session = final_chain
                .begin_native_session(1.into(), FinalChainBlockNumber::GENESIS)
                .unwrap();
            let invocation = request(0, OWNER, 200, 20_000);
            let quote = session.prepare(&invocation, &state).unwrap();
            let outcome = completed(session.invoke(&invocation, quote, &state).unwrap());
            assert_eq!(
                outcome.raw_mutations[0].operation,
                FinalChainNativeRawOperation::Put(
                    FinalChainNativeRawValue::new(LEGACY_VALIDATOR_200.to_vec()).unwrap()
                )
            );

            let extended_state = RawState::fixture();
            extended_state.set(
                DPOS_CONTRACT_ADDRESS,
                VALIDATOR_KEY,
                ConcreteRead::Present(vec![0xc8, 0xc6, 0x82, 0x27, 0x10, 0x64, 0x80, 0x80, 0x80]),
            );
            let mut extended_session = final_chain
                .begin_native_session(1.into(), FinalChainBlockNumber::GENESIS)
                .unwrap();
            assert!(matches!(
                extended_session.prepare(&invocation, &extended_state),
                Err(FinalChainNativeSessionError::RawIntegrity(_))
            ));
            assert_eq!(
                extended_session
                    .prepare(&invocation, &extended_state)
                    .unwrap_err(),
                FinalChainNativeSessionError::Aborted
            );
        },
    );
}
