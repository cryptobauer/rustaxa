use super::*;

#[test]
fn pre_magnolia_source_period_fees_are_classified_from_each_bound_record() {
    let accepted = decode_rewards_block_distributions(&[
        distribution_rlp(9, VALIDATOR_ONE, VALIDATOR_ONE, 0),
        distribution_rlp(10, VALIDATOR_TWO, VALIDATOR_TWO, 17),
    ])
    .unwrap();
    assert_eq!(
        accepted.iter().map(|row| row.period).collect::<Vec<_>>(),
        vec![9, 10]
    );
    validate_source_period_fee_exclusion(10.into(), &accepted).unwrap();
    let invalid = decode_rewards_block_distributions(&[
        distribution_rlp(9, VALIDATOR_ONE, VALIDATOR_ONE, 11),
        distribution_rlp(10, VALIDATOR_TWO, VALIDATOR_TWO, 17),
    ])
    .unwrap();
    assert!(validate_source_period_fee_exclusion(10.into(), &invalid).is_err());
    validate_source_period_fee_exclusion(0.into(), &invalid).unwrap();
}

#[test]
fn pre_magnolia_cached_source_fees_require_bound_source_period_and_zero_fee() {
    let mut prepared = plan(Vec::new());
    prepared.period = 9.into();
    prepared.expected_prior_head = 8.into();
    prepared.storage_update.cache_current_period = true;
    prepared.storage_update.current_period = 9.into();
    prepared.storage_update.current_block_stats_rlp =
        distribution_rlp(9, VALIDATOR_ONE, VALIDATOR_ONE, 11).data;
    assert!(validate_cached_source_period_fee_exclusion(10.into(), &prepared).is_err());
    prepared.storage_update.current_block_stats_rlp =
        distribution_rlp(9, VALIDATOR_ONE, VALIDATOR_ONE, 0).data;
    validate_cached_source_period_fee_exclusion(10.into(), &prepared).unwrap();
    prepared.storage_update.current_period = 10.into();
    assert_eq!(
        validate_cached_source_period_fee_exclusion(10.into(), &prepared),
        Err(FinalChainNativeSessionError::RewardsPlanMismatch)
    );
    prepared.period = 10.into();
    prepared.storage_update.current_block_stats_rlp =
        distribution_rlp(10, VALIDATOR_ONE, VALIDATOR_ONE, 11).data;
    validate_cached_source_period_fee_exclusion(10.into(), &prepared).unwrap();
}

#[test]
fn pre_magnolia_terminal_rewards_keep_nonzero_mint_no_pbft_credit_and_fault_isolation() {
    with_reward_chain_setup_for_magnolia(
        20,
        FinalChainBlockNumber::MAX,
        0,
        0,
        1,
        10.into(),
        |chain| {
            let reward_plan = plan(vec![distribution_rlp(1, VALIDATOR_ONE, VALIDATOR_ONE, 0)]);
            let mut probe = chain
                .begin_native_session_bound(reward_plan.request_id, 1.into(), 0.into())
                .unwrap();
            let before = probe.dpos_state.clone();
            assert!(before.has_complete_validator_shapes());
            let state = RewardState::from_snapshot(&before);
            let successful = probe.finish_rewards(&reward_plan, &state).unwrap();
            assert!(!successful.total_reward.is_zero());
            assert!(!before.commission_rewards.contains_key(&VALIDATOR_ONE));
            assert!(
                successful
                    .dpos_snapshot
                    .commission_rewards
                    .get(&VALIDATOR_ONE)
                    .unwrap()
                    .is_zero()
            );
            assert_eq!(
                successful.dpos_snapshot.commission_rewards[&VALIDATOR_ONE].persisted_len(),
                0
            );
            assert_eq!(
                successful.dpos_snapshot.validator_row_authority,
                before.validator_row_authority
            );
            assert!(
                successful
                    .account_mutations
                    .iter()
                    .all(|mutation| match mutation {
                        FinalChainNativeOrdinaryMutation::BalanceReplace { address, .. }
                        | FinalChainNativeOrdinaryMutation::Touch { address, .. }
                        | FinalChainNativeOrdinaryMutation::EnsureExists { address, .. }
                        | FinalChainNativeOrdinaryMutation::NonceReplace { address, .. } =>
                            *address == DPOS_CONTRACT_ADDRESS,
                    })
            );
            assert_eq!(
                probe.finish_rewards(&reward_plan, &state),
                Err(FinalChainNativeSessionError::RewardsAlreadyFinished)
            );
            let key = ConcreteStorageKey(concrete_storage_key(&[&[0, 2], &VALIDATOR_ONE]));
            assert!(
                state
                    .raw_reads
                    .borrow()
                    .iter()
                    .any(|((address, k), _)| *address == DPOS_CONTRACT_ADDRESS && *k == key.0)
            );
            for mode in 0..3 {
                let mut session = chain
                    .begin_native_session_bound(reward_plan.request_id, 1.into(), 0.into())
                    .unwrap();
                let state = RewardState::from_snapshot(&before);
                let rows = state.rows.borrow().clone();
                let balance = state.dpos_balance.borrow().clone();
                let fault = PreMagnoliaRewardFault {
                    state: &state,
                    key,
                    mode,
                };
                let error = session.finish_rewards(&reward_plan, &fault).unwrap_err();
                assert!(
                    if mode == 0 {
                        matches!(error, FinalChainNativeSessionError::StateRead(_))
                    } else {
                        matches!(error, FinalChainNativeSessionError::RawIntegrity(_))
                    },
                    "{error:?}"
                );
                assert!(session.aborted);
                assert_eq!(session.dpos_state, before);
                assert_eq!(*state.rows.borrow(), rows);
                assert_eq!(*state.dpos_balance.borrow(), balance);
                assert_eq!(
                    session.finish_rewards(&reward_plan, &state),
                    Err(FinalChainNativeSessionError::Aborted)
                );
                let mut retry = chain
                    .begin_native_session_bound(reward_plan.request_id, 1.into(), 0.into())
                    .unwrap();
                assert_eq!(
                    retry.finish_rewards(&reward_plan, &state).unwrap(),
                    successful
                );
            }
            let mut incomplete = chain
                .begin_native_session_bound(reward_plan.request_id, 1.into(), 0.into())
                .unwrap();
            incomplete.dpos_state.validator_row_authority =
                ValidatorRowAuthority::CompatibilityOnly;
            assert_eq!(
                incomplete.finish_rewards(&reward_plan, &state),
                Err(FinalChainNativeSessionError::RewardsScopeUnsupported)
            );
            let bad_plan = plan(vec![distribution_rlp(1, VALIDATOR_ONE, VALIDATOR_ONE, 11)]);
            let mut bad = chain
                .begin_native_session_bound(bad_plan.request_id, 1.into(), 0.into())
                .unwrap();
            assert!(matches!(
                bad.finish_rewards(&bad_plan, &state),
                Err(FinalChainNativeSessionError::Domain(_))
            ));
            assert!(bad.aborted);
            assert_eq!(bad.dpos_state, before);
        },
    );
}
