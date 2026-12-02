use super::*;

#[test]
fn owned_epoch_session_matches_borrowed_and_retains_owner() {
    with_owned_reward_chain_setup(
        1,
        FinalChainBlockNumber::MAX,
        0,
        0,
        2,
        FinalChainBlockNumber::GENESIS,
        |chain| {
            let epoch = 73;
            let parent = FinalChainBlockNumber::GENESIS;
            chain
                .authorize_reward_scheduler_joint_startup(epoch, parent)
                .unwrap();
            chain.complete_reward_scheduler_recovery(epoch).unwrap();
            let plan = nonboundary_plan(&chain);
            let mut borrowed = chain
                .begin_native_session_bound_at_state_api_epoch(
                    plan.request_id,
                    epoch,
                    1.into(),
                    parent,
                )
                .unwrap();
            let mut owned = chain
                .begin_owned_native_session_bound_at_state_api_epoch(
                    plan.request_id,
                    epoch,
                    1.into(),
                    parent,
                )
                .unwrap();
            assert_eq!(borrowed.dpos_state, owned.dpos_state);
            assert_eq!(borrowed.eligibility_state, owned.eligibility_state);
            assert_eq!(borrowed.eligibility_period, owned.eligibility_period);
            assert_eq!(borrowed.next_sequence, owned.next_sequence);
            assert_eq!(
                borrowed.period_start_total_vote_count,
                owned.period_start_total_vote_count
            );
            assert_eq!(
                borrowed.period_start_amount_delegated,
                owned.period_start_amount_delegated
            );
            let state_a = RewardState::from_snapshot(&borrowed.dpos_state);
            let state_b = RewardState::from_snapshot(&owned.dpos_state);
            let mut wrong_plan = plan.clone();
            wrong_plan.request_id[0] ^= 1;
            assert!(matches!(
                borrowed.finish_rewards(&wrong_plan, &state_a),
                Err(FinalChainNativeSessionError::RewardsPlanMismatch)
            ));
            assert!(matches!(
                owned.finish_rewards(&wrong_plan, &state_b),
                Err(FinalChainNativeSessionError::RewardsPlanMismatch)
            ));
            let request = delegate_request();
            let qa = borrowed.prepare(&request, &state_a).unwrap();
            let qb = owned.prepare(&request, &state_b).unwrap();
            assert_eq!(qa, qb);
            assert!(matches!(
                borrowed.finish_rewards(&plan, &state_a),
                Err(FinalChainNativeSessionError::QuoteOutstanding)
            ));
            assert!(matches!(
                owned.finish_rewards(&plan, &state_b),
                Err(FinalChainNativeSessionError::QuoteOutstanding)
            ));
            let a = borrowed.invoke(&request, qa, &state_a).unwrap();
            let b = owned.invoke(&request, qb, &state_b).unwrap();
            assert_eq!(a, b);
            let FinalChainNativeInvocationResult::Completed(outcome) = a else {
                panic!("delegate gas")
            };
            assert_eq!(outcome.status, FinalChainNativeStatus::Success);
            for mutation in &outcome.raw_mutations {
                state_a.apply(mutation);
                state_b.apply(mutation);
            }
            state_a.set_dpos_balance(3100);
            state_b.set_dpos_balance(3100);
            let ra = borrowed.finish_rewards(&plan, &state_a).unwrap();
            let rb = owned.finish_rewards(&plan, &state_b).unwrap();
            assert_eq!(ra, rb);
            assert_eq!(*state_a.raw_reads.borrow(), *state_b.raw_reads.borrow());
            assert!(matches!(
                borrowed.finish_rewards(&plan, &state_a),
                Err(FinalChainNativeSessionError::RewardsAlreadyFinished)
            ));
            assert!(matches!(
                owned.finish_rewards(&plan, &state_b),
                Err(FinalChainNativeSessionError::RewardsAlreadyFinished)
            ));
            drop(borrowed);
            drop(owned);
            let mut lifetime_session = chain
                .begin_owned_native_session_bound_at_state_api_epoch(
                    plan.request_id,
                    epoch,
                    1.into(),
                    parent,
                )
                .unwrap();
            let lifetime_state = RewardState::from_snapshot(&lifetime_session.dpos_state);
            let weak = Arc::downgrade(&chain);
            drop(chain);
            assert!(weak.upgrade().is_some());
            let quote = lifetime_session.prepare(&request, &lifetime_state).unwrap();
            let result = lifetime_session
                .invoke(&request, quote, &lifetime_state)
                .unwrap();
            assert!(matches!(
                result,
                FinalChainNativeInvocationResult::Completed(_)
            ));
            drop(lifetime_session);
            assert!(weak.upgrade().is_none());
        },
    );
}

#[test]
fn owned_epoch_session_preserves_constructor_rejections() {
    with_owned_reward_chain_setup(
        1,
        FinalChainBlockNumber::MAX,
        0,
        0,
        2,
        FinalChainBlockNumber::GENESIS,
        |chain| {
            let parent = FinalChainBlockNumber::GENESIS;
            chain
                .authorize_reward_scheduler_joint_startup(73, parent)
                .unwrap();
            chain.complete_reward_scheduler_recovery(73).unwrap();
            for (epoch, pending, expected_parent) in [(74, 1, 0), (73, 2, 0), (73, 2, 1)] {
                let a = chain
                    .begin_native_session_bound_at_state_api_epoch(
                        [0x74; 32],
                        epoch,
                        pending.into(),
                        expected_parent.into(),
                    )
                    .err()
                    .unwrap();
                let b = chain
                    .begin_owned_native_session_bound_at_state_api_epoch(
                        [0x74; 32],
                        epoch,
                        pending.into(),
                        expected_parent.into(),
                    )
                    .err()
                    .unwrap();
                assert_eq!(a, b);
            }
            assert_eq!(chain.last_block_number_typed().unwrap(), parent);
        },
    );
}

#[test]
fn owned_epoch_session_abort_isolated_from_fresh_retry() {
    with_owned_reward_chain_setup(
        1,
        FinalChainBlockNumber::MAX,
        0,
        0,
        2,
        FinalChainBlockNumber::GENESIS,
        |chain| {
            let parent = FinalChainBlockNumber::GENESIS;
            chain
                .authorize_reward_scheduler_joint_startup(73, parent)
                .unwrap();
            chain.complete_reward_scheduler_recovery(73).unwrap();
            let plan = nonboundary_plan(&chain);
            let mut failed = chain
                .begin_owned_native_session_bound_at_state_api_epoch(
                    plan.request_id,
                    73,
                    1.into(),
                    parent,
                )
                .unwrap();
            let state = RewardState::from_snapshot(&failed.dpos_state);
            state
                .rows
                .borrow_mut()
                .remove(&(DPOS_CONTRACT_ADDRESS, concrete_storage_key(&[&[4]])));
            assert!(matches!(
                failed.finish_rewards(&plan, &state),
                Err(FinalChainNativeSessionError::RawIntegrity(_))
            ));
            assert!(matches!(
                failed.finish_rewards(&plan, &state),
                Err(FinalChainNativeSessionError::Aborted)
            ));
            let mut retry = chain
                .begin_owned_native_session_bound_at_state_api_epoch(
                    plan.request_id,
                    73,
                    1.into(),
                    parent,
                )
                .unwrap();
            let fresh = RewardState::from_snapshot(&retry.dpos_state);
            retry.finish_rewards(&plan, &fresh).unwrap();
            assert_eq!(chain.last_block_number_typed().unwrap(), parent);
        },
    );
}
