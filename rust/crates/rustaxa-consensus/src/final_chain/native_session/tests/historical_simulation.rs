use super::*;

#[test]
fn historical_simulation_reads_its_staged_snapshot_without_rewards_authority() {
    with_chain(
        "historical-query-after-mutation",
        FinalChainBlockNumber::GENESIS,
        |final_chain| {
            let state = RawState::fixture();
            let mut simulation = final_chain
                .begin_native_simulation(FinalChainBlockNumber::GENESIS)
                .unwrap();
            let finalized = final_chain
                .dpos_snapshot_at_finalized_block(FinalChainBlockNumber::GENESIS)
                .unwrap();
            assert_eq!(simulation.session.dpos_state, finalized);
            assert_eq!(simulation.session.eligibility_state, finalized);
            assert_eq!(
                simulation.session.eligibility_period,
                FinalChainBlockNumber::GENESIS
            );
            assert_eq!(simulation.session.request_id, None);

            let read = simulation_request(
                FinalChainBlockNumber::GENESIS,
                0,
                address_word_input(DPOS_GET_VALIDATOR_SELECTOR, VALIDATOR),
                DPOS_GET_METHOD_GAS,
            );
            let quote = simulation.prepare(&read, &state).unwrap();
            assert_eq!(quote.required_gas, DPOS_GET_METHOD_GAS.into());
            let initial = completed(simulation.invoke(&read, quote, &state).unwrap());
            assert_eq!(initial.status, FinalChainNativeStatus::Success);
            assert_eq!(
                BigUint::from_bytes_be(&initial.output[96..128]),
                100_u32.into()
            );
            assert!(initial.account_mutations.is_empty());
            assert!(initial.raw_mutations.is_empty());
            assert!(initial.logs.is_empty());
            assert_eq!(state.reads.get(), 0);

            let mutation = simulation_request(
                FinalChainBlockNumber::GENESIS,
                1,
                commission_input(VALIDATOR, 200),
                DPOS_SET_COMMISSION_GAS,
            );
            let quote = simulation.prepare(&mutation, &state).unwrap();
            let changed = completed(simulation.invoke(&mutation, quote, &state).unwrap());
            assert_eq!(changed.status, FinalChainNativeStatus::Success);
            assert_eq!(changed.raw_mutations.len(), 1);
            assert_eq!(
                checked_validator_row_shape(&simulation.session.dpos_state, VALIDATOR).unwrap(),
                Some(ValidatorRowShape::LegacyV1)
            );
            let FinalChainNativeRawOperation::Put(row) = &changed.raw_mutations[0].operation else {
                panic!("commission must write its legacy row")
            };
            assert_eq!(rlp::Rlp::new(row.as_bytes()).item_count().unwrap(), 4);
            apply_raw_mutations(&state, &changed);

            let reread = simulation_request(
                FinalChainBlockNumber::GENESIS,
                2,
                address_word_input(DPOS_GET_VALIDATOR_SELECTOR, VALIDATOR),
                DPOS_GET_METHOD_GAS,
            );
            let quote = simulation.prepare(&reread, &state).unwrap();
            let current = completed(simulation.invoke(&reread, quote, &state).unwrap());
            assert_eq!(current.status, FinalChainNativeStatus::Success);
            assert_eq!(
                BigUint::from_bytes_be(&current.output[96..128]),
                200_u32.into()
            );
            assert!(current.raw_mutations.is_empty());

            // `accounts/abi/unpack.go::toGoType` reports the ABI data
            // length after the selector and the first missing word end.
            let malformed = simulation_request(
                FinalChainBlockNumber::GENESIS,
                3,
                DPOS_GET_TOTAL_DELEGATION_SELECTOR.to_vec(),
                0,
            );
            let quote = simulation.prepare(&malformed, &state).unwrap();
            assert_eq!(quote.required_gas, FinalChainGas::ZERO);
            let malformed = completed(simulation.invoke(&malformed, quote, &state).unwrap());
            assert_eq!(
                malformed.status,
                FinalChainNativeStatus::ContractFailure {
                    error: "abi: cannot marshal in to go type: length insufficient 0 require 32"
                        .to_owned(),
                }
            );

            let missing = simulation_request(
                FinalChainBlockNumber::GENESIS,
                4,
                address_word_input(DPOS_GET_VALIDATOR_SELECTOR, [0x99; 20]),
                DPOS_GET_METHOD_GAS,
            );
            let quote = simulation.prepare(&missing, &state).unwrap();
            let missing = completed(simulation.invoke(&missing, quote, &state).unwrap());
            assert_eq!(
                missing.status,
                FinalChainNativeStatus::ContractFailure {
                    error: "Validator does not exist".to_owned(),
                }
            );

            let short_page = simulation_request(
                FinalChainBlockNumber::GENESIS,
                5,
                address_word_input(DPOS_GET_DELEGATIONS_SELECTOR, OWNER),
                0,
            );
            let quote = simulation.prepare(&short_page, &state).unwrap();
            let short_page = completed(simulation.invoke(&short_page, quote, &state).unwrap());
            assert_eq!(
                short_page.status,
                FinalChainNativeStatus::ContractFailure {
                    error: "abi: cannot marshal in to go type: length insufficient 32 require 64"
                        .to_owned(),
                }
            );

            let mut padded_address =
                address_word_input(DPOS_GET_TOTAL_DELEGATION_SELECTOR, [0x99; 20]);
            padded_address[4..16].fill(0xaa);
            let padded_address =
                simulation_request(FinalChainBlockNumber::GENESIS, 6, padded_address, 0);
            let quote = simulation.prepare(&padded_address, &state).unwrap();
            let padded_address =
                completed(simulation.invoke(&padded_address, quote, &state).unwrap());
            assert_eq!(padded_address.status, FinalChainNativeStatus::Success);
            assert_eq!(padded_address.output, vec![0; 32]);

            assert!(matches!(
                final_chain.begin_native_simulation(FinalChainBlockNumber::new(1)),
                Err(FinalChainNativeSessionError::HistoricalPeriodNotFinalized {
                    requested,
                    finalized_head,
                }) if requested == FinalChainBlockNumber::new(1)
                    && finalized_head == FinalChainBlockNumber::GENESIS
            ));
        },
    );
}

#[test]
fn historical_simulation_selects_exact_current_and_delayed_snapshots() {
    let rewards = FinalChainRewardsConfig {
        magnolia_period: FinalChainBlockNumber::GENESIS,
        cornus_period: FinalChainBlockNumber::GENESIS,
        cacti_period: FinalChainBlockNumber::MAX,
        ..Default::default()
    };
    with_chain_dpos_config(
        "historical-query-delayed-state",
        rewards,
        FinalChainBlockNumber::MAX,
        GenesisDposConfig {
            eligibility_balance_threshold: U256::from(1_000).into(),
            vote_eligibility_balance_step: U256::from(1_000).into(),
            validator_maximum_stake: U256::from(30_000).into(),
            delegation_delay: 1,
            ..Default::default()
        },
        |final_chain| {
            let genesis = final_chain
                .dpos_snapshot_at_finalized_block(FinalChainBlockNumber::GENESIS)
                .unwrap();
            let mut at_one = genesis.clone();
            at_one
                .validator_metadata
                .get_mut(&VALIDATOR)
                .unwrap()
                .commission = 111;
            at_one.vote_counts.insert(VALIDATOR, 11);
            let mut at_two = at_one.clone();
            at_two
                .validator_metadata
                .get_mut(&VALIDATOR)
                .unwrap()
                .commission = 222;
            at_two.vote_counts.insert(VALIDATOR, 22);
            final_chain
                .insert_dpos_snapshot(1.into(), at_one.clone())
                .unwrap();
            final_chain
                .insert_dpos_snapshot(2.into(), at_two.clone())
                .unwrap();
            final_chain
                .storage
                .final_chain()
                .write_block_header(1, H256::from_low_u64_be(1), &[0xc0], &[0xc0])
                .unwrap();
            final_chain
                .storage
                .final_chain()
                .write_block_header(2, H256::from_low_u64_be(2), &[0xc0], &[0xc0])
                .unwrap();
            assert_eq!(
                final_chain.last_block_number_typed().unwrap(),
                FinalChainBlockNumber::new(2)
            );

            let state = RawState::fixture();
            let mut simulation = final_chain
                .begin_native_simulation(FinalChainBlockNumber::new(1))
                .unwrap();
            assert_eq!(simulation.session.dpos_state, at_one);
            assert_eq!(simulation.session.eligibility_state, genesis);
            assert_eq!(
                simulation.session.eligibility_period,
                FinalChainBlockNumber::GENESIS
            );

            let validator = simulation_request(
                1.into(),
                0,
                address_word_input(DPOS_GET_VALIDATOR_SELECTOR, VALIDATOR),
                DPOS_GET_METHOD_GAS,
            );
            let quote = simulation.prepare(&validator, &state).unwrap();
            let result = completed(simulation.invoke(&validator, quote, &state).unwrap());
            assert_eq!(
                BigUint::from_bytes_be(&result.output[96..128]),
                111_u32.into()
            );

            let votes = simulation_request(
                1.into(),
                1,
                address_word_input(DPOS_GET_VALIDATOR_ELIGIBLE_VOTES_SELECTOR, VALIDATOR),
                DPOS_DEFAULT_METHOD_GAS,
            );
            let quote = simulation.prepare(&votes, &state).unwrap();
            let result = completed(simulation.invoke(&votes, quote, &state).unwrap());
            assert_eq!(BigUint::from_bytes_be(&result.output), 10_u32.into());
            drop(simulation);

            final_chain
                .dpos_snapshots
                .lock()
                .unwrap()
                .remove(&FinalChainBlockNumber::new(1));
            assert!(matches!(
                final_chain.begin_native_simulation(FinalChainBlockNumber::new(2)),
                Err(FinalChainNativeSessionError::Domain(_))
            ));
        },
    );
}
