use super::*;

#[test]
fn expiring_jail_cleanup_follows_deferred_dpos_rows() {
    let fixture: Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/current_rewards_public.json"
    )))
    .unwrap();
    let zero_yield = &fixture["zero_yield_end_block"];
    let jail_expiry = fixture["jailed_validator_cleanup"]["periods"]
        .as_array()
        .unwrap()
        .iter()
        .find(|period| period["period"] == 5)
        .unwrap();

    with_reward_chain(0, |chain| {
        seed_committed_jail(chain, 1);
        let reward_plan = plan(vec![distribution_rlp(1, VALIDATOR_ONE, VALIDATOR_ONE, 11)]);
        let mut session = chain
            .begin_native_session_bound(
                reward_plan.request_id,
                1.into(),
                FinalChainBlockNumber::GENESIS,
            )
            .unwrap();
        let state = RewardState::from_snapshot(&session.dpos_state);
        let delegate = delegate_request();
        let quote = session.prepare(&delegate, &state).unwrap();
        let FinalChainNativeInvocationResult::Completed(delegate_outcome) =
            session.invoke(&delegate, quote, &state).unwrap()
        else {
            panic!("delegate fixture has sufficient gas")
        };
        for mutation in &delegate_outcome.raw_mutations {
            state.apply(mutation);
        }
        state.set_dpos_balance(3_100);

        let outcome = session.finish_rewards(&reward_plan, &state).unwrap();
        assert_eq!(outcome.raw_mutations.len(), 3);
        let expected_dpos = zero_yield["end_block_ordered_raw_writes"]
            .as_array()
            .unwrap();
        for (actual, expected) in outcome.raw_mutations[..2].iter().zip(expected_dpos) {
            assert_eq!(hex_bytes(actual.address), expected["address"]);
            assert_eq!(hex_bytes(actual.key.0), expected["key"]);
            assert_eq!(hex_bytes(mutation_value(actual)), expected["value"]);
        }
        let expected_slashing = &jail_expiry["ordered_raw_writes"][0];
        let actual_slashing = &outcome.raw_mutations[2];
        assert_eq!(
            hex_bytes(actual_slashing.address),
            expected_slashing["address"]
        );
        assert_eq!(hex_bytes(actual_slashing.key.0), expected_slashing["key"]);
        assert_eq!(
            hex_bytes(mutation_value(actual_slashing)),
            expected_slashing["value"]
        );
        assert_eq!(
            actual_slashing.expected,
            ConcreteRead::Present(hex_decode(
                jail_expiry["before_end_block"][0]["value"]
                    .as_str()
                    .unwrap()
            ))
        );
        assert_eq!(
            outcome.dpos_snapshot.slashing_jailed_validators,
            Vec::<[u8; 20]>::new()
        );
        assert_eq!(
            outcome.dpos_snapshot.slashing_jail_blocks[&ZERO_YIELD_DELEGATOR],
            1
        );
    });
}

#[test]
fn jailed_cleanup_expires_equality_but_preserves_jail_block_row() {
    let fixture: Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/current_rewards_public.json"
    )))
    .unwrap();
    let jail_expiry = fixture["jailed_validator_cleanup"]["periods"]
        .as_array()
        .unwrap()
        .iter()
        .find(|period| period["period"] == 5)
        .unwrap();

    with_current_reward_chain(|chain| {
        seed_committed_jail(chain, 1);
        let reward_plan = plan(Vec::new());
        let mut session = chain
            .begin_native_session_bound(
                reward_plan.request_id,
                1.into(),
                FinalChainBlockNumber::GENESIS,
            )
            .unwrap();
        let state = RewardState::from_snapshot(&session.dpos_state);
        let outcome = session.finish_rewards(&reward_plan, &state).unwrap();

        assert_eq!(outcome.raw_mutations.len(), 1);
        let expected = &jail_expiry["ordered_raw_writes"][0];
        let mutation = &outcome.raw_mutations[0];
        assert_eq!(hex_bytes(mutation.address), expected["address"]);
        assert_eq!(hex_bytes(mutation.key.0), expected["key"]);
        assert_eq!(hex_bytes(mutation_value(mutation)), expected["value"]);
        assert_eq!(
            mutation.expected,
            ConcreteRead::Present(hex_decode(
                jail_expiry["before_end_block"][0]["value"]
                    .as_str()
                    .unwrap()
            ))
        );
        assert!(outcome.dpos_snapshot.slashing_jailed_validators.is_empty());
        assert_eq!(
            outcome.dpos_snapshot.slashing_jail_blocks[&ZERO_YIELD_DELEGATOR],
            1
        );
        let canonical =
            canonical_concrete_precompile_storage(&outcome.dpos_snapshot, true).unwrap();
        let list_slot = jail_expiry["after"]["slots"]
            .as_array()
            .unwrap()
            .iter()
            .find(|slot| slot["name"] == "jailed_validators")
            .unwrap();
        let key = fixed_hex::<32>(list_slot["key"].as_str().unwrap());
        let actual = canonical
            .get(&(SLASHING_CONTRACT_ADDRESS, key))
            .and_then(|values| values.first())
            .cloned()
            .unwrap_or_default();
        assert_eq!(actual, hex_decode(list_slot["value"].as_str().unwrap()));
    });
}

#[test]
fn newly_staged_slashing_rows_remain_out_of_terminal_scope() {
    with_current_reward_chain(|chain| {
        let reward_plan = plan(Vec::new());
        let mut session = chain
            .begin_native_session_bound(
                reward_plan.request_id,
                1.into(),
                FinalChainBlockNumber::GENESIS,
            )
            .unwrap();
        session
            .dpos_state
            .slashing_jail_blocks
            .insert(ZERO_YIELD_DELEGATOR, 3);
        session
            .dpos_state
            .slashing_jailed_validators
            .push(ZERO_YIELD_DELEGATOR);
        let state = RewardState::from_snapshot(&session.dpos_state);

        assert!(matches!(
            session.finish_rewards(&reward_plan, &state),
            Err(FinalChainNativeSessionError::RewardsScopeUnsupported)
        ));
        assert!(!session.finished_rewards);
        assert!(!session.aborted);
    });
}

#[test]
fn jailed_cleanup_rejects_missing_or_mismatched_jail_block_row() {
    with_current_reward_chain(|chain| {
        seed_committed_jail(chain, 1);
        let reward_plan = plan(Vec::new());
        let jail_key = concrete_storage_key(&[&[0], &ZERO_YIELD_DELEGATOR]);
        for observed in [ConcreteRead::Absent, ConcreteRead::Present(vec![2])] {
            let mut session = chain
                .begin_native_session_bound(
                    reward_plan.request_id,
                    1.into(),
                    FinalChainBlockNumber::GENESIS,
                )
                .unwrap();
            let state = RewardState::from_snapshot(&session.dpos_state);
            state
                .rows
                .borrow_mut()
                .insert((SLASHING_CONTRACT_ADDRESS, jail_key), observed);

            assert!(matches!(
                session.finish_rewards(&reward_plan, &state),
                Err(FinalChainNativeSessionError::RawIntegrity(message))
                    if message == "slashing validator jail block raw/domain facts disagree"
            ));
            assert!(session.aborted);
        }
    });
}

#[test]
fn jailed_cleanup_treats_authenticated_absent_jail_block_as_zero() {
    with_current_reward_chain(|chain| {
        seed_committed_jail_list_without_block(chain);
        let reward_plan = plan(Vec::new());
        let mut session = chain
            .begin_native_session_bound(
                reward_plan.request_id,
                1.into(),
                FinalChainBlockNumber::GENESIS,
            )
            .unwrap();
        let state = RewardState::from_snapshot(&session.dpos_state);
        let jail_key = ConcreteStorageKey(concrete_storage_key(&[&[0], &ZERO_YIELD_DELEGATOR]));
        assert_eq!(
            state
                .raw_storage(SLASHING_CONTRACT_ADDRESS, &jail_key)
                .unwrap(),
            ConcreteRead::Absent
        );

        let outcome = session.finish_rewards(&reward_plan, &state).unwrap();
        assert_eq!(outcome.raw_mutations.len(), 1);
        assert_eq!(mutation_value(&outcome.raw_mutations[0]), vec![0xc0]);
        assert!(outcome.dpos_snapshot.slashing_jailed_validators.is_empty());
        assert!(outcome.dpos_snapshot.slashing_jail_blocks.is_empty());
    });
}
