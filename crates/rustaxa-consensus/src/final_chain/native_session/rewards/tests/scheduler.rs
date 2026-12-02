use super::*;

#[test]
fn all_future_committed_jail_list_requires_scheduler_provenance() {
    with_current_reward_chain(|chain| {
        seed_committed_jail(chain, 3);
        let reward_plan = plan(Vec::new());
        let mut session = chain
            .begin_native_session_bound(
                reward_plan.request_id,
                1.into(),
                FinalChainBlockNumber::GENESIS,
            )
            .unwrap();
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
fn scheduler_bound_all_future_list_runs_first_scan_and_prepares_timer() {
    with_current_reward_chain(|chain| {
        seed_committed_jail(chain, 3);
        let reward_plan = plan(Vec::new());
        chain
            .authorize_reward_scheduler_joint_startup(17, FinalChainBlockNumber::GENESIS)
            .unwrap();
        chain.complete_reward_scheduler_recovery(17).unwrap();
        let mut session = chain
            .begin_native_session_bound_at_state_api_epoch(
                reward_plan.request_id,
                17,
                1.into(),
                FinalChainBlockNumber::GENESIS,
            )
            .unwrap();
        let state = RewardState::from_snapshot(&session.dpos_state);

        let outcome = session.finish_rewards(&reward_plan, &state).unwrap();
        assert_eq!(outcome.raw_mutations.len(), 1);
        assert_eq!(
            mutation_value(&outcome.raw_mutations[0]),
            encode_slashing_jailed_list(&outcome.dpos_snapshot)
        );
        assert_eq!(
            outcome.dpos_snapshot.slashing_jailed_validators,
            vec![ZERO_YIELD_DELEGATOR]
        );
        assert!(outcome.scheduler_successor.is_some());
    });
}

#[test]
fn decreasing_cacti_jail_duration_requires_scheduler_provenance() {
    with_reward_chain_and_jail_policy(1, FinalChainBlockNumber::GENESIS, 100, 1, |chain| {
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

        assert!(matches!(
            session.finish_rewards(&reward_plan, &state),
            Err(FinalChainNativeSessionError::RewardsScopeUnsupported)
        ));
        assert!(!session.finished_rewards);
        assert!(!session.aborted);
    });
}

#[test]
fn scheduler_bound_decreasing_jail_duration_uses_live_timer_authority() {
    with_reward_chain_and_jail_policy(1, FinalChainBlockNumber::GENESIS, 100, 1, |chain| {
        seed_committed_jail(chain, 1);
        let reward_plan = plan(Vec::new());
        chain
            .authorize_reward_scheduler_joint_startup(17, FinalChainBlockNumber::GENESIS)
            .unwrap();
        chain.complete_reward_scheduler_recovery(17).unwrap();
        let mut session = chain
            .begin_native_session_bound_at_state_api_epoch(
                reward_plan.request_id,
                17,
                1.into(),
                FinalChainBlockNumber::GENESIS,
            )
            .unwrap();
        let state = RewardState::from_snapshot(&session.dpos_state);

        let outcome = session.finish_rewards(&reward_plan, &state).unwrap();
        assert!(outcome.dpos_snapshot.slashing_jailed_validators.is_empty());
        assert_eq!(outcome.raw_mutations.len(), 1);
        assert!(outcome.scheduler_successor.is_some());
    });
}

#[cfg(feature = "synthetic-fixtures")]
#[test]
fn batched_cleanup_keeps_committed_visibility_policy() {
    with_owned_reward_chain_setup(
        1,
        FinalChainBlockNumber::MAX,
        0,
        0,
        1,
        FinalChainBlockNumber::GENESIS,
        |mut chain| {
            Arc::get_mut(&mut chain)
                .unwrap()
                .configure_synthetic_batched_lifecycle();
            seed_committed_jail(&chain, 3);
            let committed = chain
                .dpos_snapshot_at_finalized_block(FinalChainBlockNumber::GENESIS)
                .unwrap();
            let visible = chain
                .reward_cleanup_visible_snapshot(FinalChainBlockNumber::GENESIS, &committed, None)
                .unwrap()
                .unwrap();
            assert_eq!(
                visible.slashing_jailed_validators,
                committed.slashing_jailed_validators
            );
            assert_eq!(visible.slashing_jail_blocks, committed.slashing_jail_blocks);
            let mut changed = committed.clone();
            changed.slashing_jailed_validators.clear();
            assert!(
                chain
                    .reward_cleanup_visible_snapshot(FinalChainBlockNumber::GENESIS, &changed, None)
                    .is_err()
            );
        },
    );
}

#[test]
fn due_cleanup_uses_only_account_gated_absence_for_empty_source() {
    with_current_reward_chain(|chain| {
        seed_committed_jail(chain, 3);
        let reward_plan = plan(Vec::new());
        chain
            .authorize_reward_scheduler_joint_startup(17, FinalChainBlockNumber::GENESIS)
            .unwrap();
        chain.complete_reward_scheduler_recovery(17).unwrap();
        for mode in 0..4 {
            let mut session = chain
                .begin_native_session_bound_at_state_api_epoch(
                    reward_plan.request_id,
                    17,
                    1.into(),
                    FinalChainBlockNumber::GENESIS,
                )
                .unwrap();
            let original = session.dpos_state.slashing_jailed_validators.clone();
            let state = RewardState::from_snapshot(&session.dpos_state);
            state
                .rows
                .borrow_mut()
                .remove(&(SLASHING_CONTRACT_ADDRESS, slashing_jailed_validators_key()));
            let result = session.finish_rewards(
                &reward_plan,
                &CleanupAccountRead {
                    state: &state,
                    mode,
                },
            );
            match mode {
                0 => {
                    let result = result.unwrap();
                    assert_eq!(result.dpos_snapshot.slashing_jailed_validators, original);
                    assert!(
                        result
                            .raw_mutations
                            .iter()
                            .all(|row| row.address != SLASHING_CONTRACT_ADDRESS)
                    );
                    assert_eq!(
                        result.scheduler_successor,
                        session
                            .reward_scheduler_basis
                            .map(|basis| basis.successor(0))
                    );
                }
                1 => assert!(matches!(
                    result,
                    Err(FinalChainNativeSessionError::RawIntegrity(_))
                )),
                2 => assert!(matches!(
                    result,
                    Err(FinalChainNativeSessionError::StateRead(
                        FinalChainNativeStateReadError::State(
                            ConcreteReadError::IdentityMismatch { .. }
                        )
                    ))
                )),
                _ => assert!(matches!(
                    result,
                    Err(FinalChainNativeSessionError::StateRead(
                        FinalChainNativeStateReadError::State(
                            ConcreteReadError::HistoryUnavailable(_)
                        )
                    ))
                )),
            }
        }
    });
}
