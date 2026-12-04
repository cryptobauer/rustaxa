use super::*;

#[test]
fn pending_jail_getters_replay_checks_frozen_view_and_forged_results() {
    use crate::native_projection_context::FinalChainNativeInvocationContext;
    use rustaxa_storage::{ConcreteStateLifecycle, ConcreteStateMutationBatch};
    let rewards = FinalChainRewardsConfig {
        magnolia_period: 1.into(),
        cornus_period: FinalChainBlockNumber::MAX,
        ..Default::default()
    };
    with_arc_chain_dpos_config(
        "pending-jail-frozen-replay",
        rewards,
        FinalChainBlockNumber::MAX,
        GenesisDposConfig::default(),
        |chain| {
            chain
                .authorize_reward_scheduler_joint_startup(91, 0.into())
                .unwrap();
            chain.complete_reward_scheduler_recovery(91).unwrap();
            let path = crate::test_paths::new_path("jail-frozen-replay");
            let lifecycle = ConcreteStateLifecycle::create_fresh_exclusive(
                &path,
                [7; 32],
                ConcreteStateMutationBatch::default(),
                vec![],
            )
            .unwrap();
            let identity = lifecycle.prior_reader().identity();
            let reader = std::sync::Arc::new(lifecycle.open_retained_checkpoint(identity).unwrap());
            let seed = chain
                .begin_native_session_bound_at_state_api_epoch([0x39; 32], 91, 1.into(), 0.into())
                .unwrap();
            let view = std::rc::Rc::new(
                frozen_eligibility::FrozenEligibility::from_owner(
                    reader,
                    identity,
                    [0x39; 32],
                    (91, 1),
                    0,
                    1,
                    seed.reward_scheduler_basis.unwrap(),
                )
                .unwrap(),
            );
            drop(seed);
            for (input, output) in [
                (
                    address_word_input(SLASHING_GET_JAIL_BLOCK_SELECTOR, VALIDATOR),
                    abi_word_from_u64(0).to_vec(),
                ),
                (
                    SLASHING_GET_JAILED_VALIDATORS_SELECTOR.to_vec(),
                    encode_abi_address_array(&[]),
                ),
            ] {
                let mut request = simulation_request(1.into(), 0, input, SLASHING_GET_METHOD_GAS);
                request.contract = SLASHING_CONTRACT_ADDRESS;
                request.state_address = SLASHING_CONTRACT_ADDRESS;
                let context = FinalChainNativeInvocationContext {
                    request: request.clone(),
                    accounts: vec![],
                    raw_reads: vec![],
                    ordinary_mutations: vec![],
                    raw_mutations: vec![],
                };
                let expected = crate::concrete_state_projection::FinalChainConcreteInvocation {
                    supplied_gas: SLASHING_GET_METHOD_GAS,
                    required_gas: SLASHING_GET_METHOD_GAS,
                    gas_used: SLASHING_GET_METHOD_GAS,
                    output,
                    ..Default::default()
                };
                for change in 0..7 {
                    let mut session = chain
                        .begin_native_session_bound_at_state_api_epoch(
                            [0x39; 32],
                            91,
                            1.into(),
                            0.into(),
                        )
                        .unwrap();
                    session
                        .eligibility_state
                        .slashing_jail_blocks
                        .insert(VALIDATOR, 99);
                    session
                        .eligibility_state
                        .slashing_jailed_validators
                        .push(VALIDATOR);
                    session
                        .install_pending_delayed_view(std::rc::Rc::clone(&view))
                        .unwrap();
                    let mut candidate = expected.clone();
                    let mut forged_context = context.clone();
                    match change {
                        1 => candidate.output.push(1),
                        2 => candidate.gas_used += 1,
                        3 => candidate.error = "forged".into(),
                        4 => candidate
                            .logs
                            .push(crate::final_chain_execution::FinalChainEvmLog {
                                address: SLASHING_CONTRACT_ADDRESS,
                                topics: vec![],
                                data: vec![1],
                            }),
                        5 => forged_context.ordinary_mutations.push(
                            FinalChainNativeOrdinaryMutation::EnsureExists {
                                address: SLASHING_CONTRACT_ADDRESS,
                                expected_exists: false,
                            },
                        ),
                        6 => forged_context
                            .raw_mutations
                            .push(FinalChainNativeRawMutation {
                                address: SLASHING_CONTRACT_ADDRESS,
                                key: rustaxa_types::concrete_state::ConcreteStorageKey([1; 32]),
                                expected: rustaxa_types::concrete_state::ConcreteRead::Absent,
                                operation: FinalChainNativeRawOperation::Delete,
                            }),
                        _ => (),
                    }
                    assert_eq!(
                        session.replay_context(&forged_context, &candidate).is_ok(),
                        change == 0
                    );
                }
                let state = RawState::fixture();
                let mut live = chain
                    .begin_native_session_bound_at_state_api_epoch(
                        [0x39; 32],
                        91,
                        1.into(),
                        0.into(),
                    )
                    .unwrap();
                live.eligibility_state
                    .slashing_jail_blocks
                    .insert(VALIDATOR, 99);
                live.eligibility_state
                    .slashing_jailed_validators
                    .push(VALIDATOR);
                live.install_pending_delayed_view(std::rc::Rc::clone(&view))
                    .unwrap();
                let quote = live.prepare(&request, &state).unwrap();
                let result = completed(live.invoke(&request, quote, &state).unwrap());
                assert_eq!(result.output, expected.output);
            }
            drop(view);
            drop(lifecycle);
            std::fs::remove_dir_all(path).unwrap();
        },
    );
}

#[test]
fn pending_jail_getters_reject_missing_physical_view() {
    let rewards = FinalChainRewardsConfig {
        magnolia_period: 1.into(),
        cornus_period: FinalChainBlockNumber::MAX,
        ..Default::default()
    };
    with_arc_chain_dpos_config(
        "pending-jail-missing-view",
        rewards,
        FinalChainBlockNumber::MAX,
        GenesisDposConfig::default(),
        |chain| {
            chain
                .authorize_reward_scheduler_joint_startup(91, 0.into())
                .unwrap();
            chain.complete_reward_scheduler_recovery(91).unwrap();
            for (input, gas) in [
                (
                    SLASHING_GET_JAIL_BLOCK_SELECTOR.to_vec(),
                    SLASHING_GET_METHOD_GAS,
                ),
                (
                    address_word_input(SLASHING_GET_JAIL_BLOCK_SELECTOR, VALIDATOR),
                    0,
                ),
            ] {
                let mut session = chain
                    .begin_native_session_bound_at_state_api_epoch(
                        [0x39; 32],
                        91,
                        1.into(),
                        0.into(),
                    )
                    .unwrap();
                let state = RawState::fixture();
                let mut request = simulation_request(1.into(), 0, input, gas);
                request.contract = SLASHING_CONTRACT_ADDRESS;
                request.state_address = SLASHING_CONTRACT_ADDRESS;
                let quote = session.prepare(&request, &state).unwrap();
                match session.invoke(&request, quote, &state).unwrap() {
                    FinalChainNativeInvocationResult::InsufficientGas { .. } => {
                        assert_eq!(gas, 0)
                    }
                    FinalChainNativeInvocationResult::Completed(outcome) => {
                        assert_eq!(gas, SLASHING_GET_METHOD_GAS);
                        assert!(
                            matches!(outcome.status, FinalChainNativeStatus::ContractFailure { error } if error == "abi: cannot marshal in to go type: length insufficient 0 require 32")
                        );
                    }
                }
            }
            for input in [
                address_word_input(SLASHING_GET_JAIL_BLOCK_SELECTOR, VALIDATOR),
                SLASHING_GET_JAILED_VALIDATORS_SELECTOR.to_vec(),
            ] {
                let mut session = chain
                    .begin_native_session_bound_at_state_api_epoch(
                        [0x39; 32],
                        91,
                        1.into(),
                        0.into(),
                    )
                    .unwrap();
                let state = RawState::fixture();
                let mut request = simulation_request(1.into(), 0, input, SLASHING_GET_METHOD_GAS);
                request.contract = SLASHING_CONTRACT_ADDRESS;
                request.state_address = SLASHING_CONTRACT_ADDRESS;
                let quote = session.prepare(&request, &state).unwrap();
                assert!(matches!(session.invoke(&request, quote, &state),
                    Err(FinalChainNativeSessionError::Domain(message)) if message == "FINAL_CHAIN_DELAYED_VIEW_REQUIRED"));
            }
        },
    );
}

#[test]
fn owned_pending_delayed_authority_and_real_query_parity() {
    for delay in [0_u64, 2] {
        let rewards = FinalChainRewardsConfig {
            magnolia_period: 7.into(),
            cornus_period: FinalChainBlockNumber::MAX,
            ..Default::default()
        };
        let dpos = GenesisDposConfig {
            eligibility_balance_threshold: U256::from(1_000).into(),
            vote_eligibility_balance_step: U256::from(1_000).into(),
            validator_maximum_stake: U256::from(30_000).into(),
            delegation_delay: delay,
            ..Default::default()
        };
        owned_delayed_real_fixture::with_real_owner(rewards, dpos, |chain, reader| {
            let parent = FinalChainBlockNumber::new(1);
            chain
                .authorize_reward_scheduler_joint_startup(91, parent)
                .unwrap();
            chain.complete_reward_scheduler_recovery(91).unwrap();
            let request_id = [0x39; 32];
            let selected = FinalChainBlockNumber::new(1_u64.saturating_sub(delay));
            let mut borrowed = chain
                .begin_native_session_bound_at_state_api_epoch(request_id, 91, 2.into(), parent)
                .unwrap();
            let mut owned = chain
                .begin_owned_native_session_bound_at_state_api_epoch(
                    request_id,
                    91,
                    2.into(),
                    parent,
                )
                .unwrap();
            let view = chain
                .bind_pending_delayed_view(request_id, 91, 1, 2.into(), parent, reader)
                .unwrap();
            assert_eq!(view.state.identity.period, selected);
            borrowed
                .install_pending_delayed_view(std::rc::Rc::clone(&view))
                .unwrap();
            owned.install_pending_delayed_view(view).unwrap();
            let expected = chain.dpos_snapshot_at_finalized_block(selected).unwrap();
            assert_eq!(borrowed.eligibility_period, selected);
            assert_eq!(owned.eligibility_period, selected);
            assert_eq!(borrowed.eligibility_state, expected);
            assert_eq!(owned.eligibility_state, expected);
            if delay == 0 {
                assert_eq!(selected, parent);
            }
            let state_a = RawState::fixture();
            let state_b = RawState::fixture();
            let request = simulation_request(
                2.into(),
                0,
                address_word_input(DPOS_GET_VALIDATOR_ELIGIBLE_VOTES_SELECTOR, VALIDATOR),
                DPOS_DEFAULT_METHOD_GAS,
            );
            let qa = borrowed.prepare(&request, &state_a).unwrap();
            let qb = owned.prepare(&request, &state_b).unwrap();
            assert_eq!(qa, qb);
            let left = borrowed.invoke(&request, qa, &state_a).unwrap();
            let right = owned.invoke(&request, qb, &state_b).unwrap();
            assert_eq!(left, right);
            let result = completed(left);
            assert_eq!(result.status, FinalChainNativeStatus::Success);
            assert_eq!(
                BigUint::from_bytes_be(&result.output),
                BigUint::from(*expected.vote_counts.get(&VALIDATOR).unwrap())
            );
            drop(borrowed);
            drop(owned);
            let current = chain
                .dpos_snapshots
                .lock()
                .unwrap()
                .get(&parent)
                .unwrap()
                .clone();
            chain
                .dpos_snapshots
                .lock()
                .unwrap()
                .get_mut(&parent)
                .unwrap()
                .validator_row_authority = ValidatorRowAuthority::CompatibilityOnly;
            assert!(matches!(
                chain.begin_owned_native_session_bound_at_state_api_epoch(
                    request_id,
                    91,
                    2.into(),
                    parent
                ),
                Err(FinalChainNativeSessionError::PreMagnoliaUnsupported)
            ));
            chain.dpos_snapshots.lock().unwrap().insert(parent, current);
            if delay != 0 {
                let old = chain
                    .dpos_snapshots
                    .lock()
                    .unwrap()
                    .get(&selected)
                    .unwrap()
                    .clone();
                chain
                    .dpos_snapshots
                    .lock()
                    .unwrap()
                    .get_mut(&selected)
                    .unwrap()
                    .validator_row_authority = ValidatorRowAuthority::CompatibilityOnly;
                assert!(matches!(
                    chain.begin_owned_native_session_bound_at_state_api_epoch(
                        request_id,
                        91,
                        2.into(),
                        parent
                    ),
                    Err(FinalChainNativeSessionError::PreMagnoliaUnsupported)
                ));
                chain.dpos_snapshots.lock().unwrap().remove(&selected);
                assert!(matches!(
                    chain.begin_owned_native_session_bound_at_state_api_epoch(
                        request_id,
                        91,
                        2.into(),
                        parent
                    ),
                    Err(FinalChainNativeSessionError::Domain(_))
                ));
                chain.dpos_snapshots.lock().unwrap().insert(selected, old);
            }
            assert!(
                chain
                    .begin_owned_native_session_bound_at_state_api_epoch(
                        request_id,
                        91,
                        2.into(),
                        parent
                    )
                    .is_ok()
            );
            assert_eq!(chain.last_block_number_typed().unwrap(), parent);
        });
    }
}

#[test]
fn owned_compatibility_authority_is_accepted_in_existing_cornus_scope() {
    let rewards = FinalChainRewardsConfig {
        magnolia_period: 7.into(),
        cornus_period: FinalChainBlockNumber::GENESIS,
        ..Default::default()
    };
    with_arc_chain_dpos_config(
        "owned-compatibility-cornus",
        rewards,
        FinalChainBlockNumber::MAX,
        GenesisDposConfig::default(),
        |chain| {
            chain
                .authorize_reward_scheduler_joint_startup(91, FinalChainBlockNumber::GENESIS)
                .unwrap();
            chain.complete_reward_scheduler_recovery(91).unwrap();
            chain
                .dpos_snapshots
                .lock()
                .unwrap()
                .get_mut(&FinalChainBlockNumber::GENESIS)
                .unwrap()
                .validator_row_authority = ValidatorRowAuthority::CompatibilityOnly;
            assert!(
                chain
                    .begin_native_session_bound_at_state_api_epoch(
                        [0x39; 32],
                        91,
                        1.into(),
                        0.into()
                    )
                    .is_ok()
            );
            assert!(
                chain
                    .begin_owned_native_session_bound_at_state_api_epoch(
                        [0x39; 32],
                        91,
                        1.into(),
                        0.into()
                    )
                    .is_ok()
            );
        },
    );
}
