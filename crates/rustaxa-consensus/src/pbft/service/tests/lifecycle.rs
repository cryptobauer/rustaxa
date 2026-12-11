//! Checks native transition planning and durable publication.

use super::*;

#[test]
fn service_commits_lifecycle_storage_before_runtime_publication() {
    let (path, storage) = temp_storage("rustaxa_consensus_pbft_service_lifecycle_commit");
    storage.pbft().write_manager_field(0, 1).unwrap();
    storage.pbft().write_manager_field(1, 1).unwrap();
    storage.pbft().write_manager_field(2, 1_500).unwrap();
    storage.pbft().write_manager_status(2, true).unwrap();
    storage.pbft().write_manager_status(3, true).unwrap();
    let service = PbftService::restore(storage.clone(), config(1)).expect("service restores");
    crate::pbft_vote_storage::save_own_verified_vote(
        storage.as_ref(),
        crate::pbft_vote_storage::PbftVoteStorageRecord {
            hash: H256::repeat_byte(0xbc),
            vote_rlp: vec![0xc0],
        },
    )
    .expect("own vote persists");

    let outcome = service
        .execute_lifecycle_transition(PbftManagerLifecycleTransitionRequest {
            kind: crate::pbft::manager::PbftManagerTransitionKind::ResetConsensus,
            target_period: 10,
            target_round: 4,
            has_network_next_voting_step: false,
            network_next_voting_step: 0,
        })
        .expect("transition commits");

    assert_eq!(outcome.status, PbftManagerTransitionStorageStatus::Applied);
    assert_eq!((outcome.snapshot.round, outcome.snapshot.step), (4, 1));
    assert!(!outcome.snapshot.already_next_voted_value);
    assert!(!outcome.snapshot.already_next_voted_null);
    assert_eq!(storage.pbft().manager_field(0).unwrap(), Some(4));
    assert_eq!(storage.pbft().manager_field(1).unwrap(), Some(1));
    assert_eq!(storage.pbft().manager_status(2).unwrap(), Some(false));
    assert_eq!(storage.pbft().manager_status(3).unwrap(), Some(false));
    assert!(
        storage
            .pbft()
            .own_verified_vote_records()
            .unwrap()
            .is_empty()
    );
    assert!(outcome.clear_broadcasted_vote_sidecars);
    assert!(outcome.reset_current_round_timer);

    drop(service);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn service_rejects_invalid_lifecycle_facts_without_mutation() {
    let (path, storage) = temp_storage("rustaxa_consensus_pbft_service_lifecycle_reject");
    let service = PbftService::restore(storage, config(1)).expect("service restores");
    let before = service.manager_state().state.snapshot();

    let unknown = service
        .execute_lifecycle_transition(PbftManagerLifecycleTransitionRequest {
            kind: crate::pbft::manager::PbftManagerTransitionKind::Unknown,
            target_period: 10,
            target_round: 4,
            has_network_next_voting_step: false,
            network_next_voting_step: 0,
        })
        .expect("unknown kind rejects");
    assert_eq!(unknown.status, PbftManagerTransitionStorageStatus::Rejected);
    assert_eq!(unknown.snapshot, before);
    assert_eq!(unknown.error_code, "PBFT_MANAGER_TRANSITION_UNKNOWN_KIND");
    assert!(!unknown.remove_cert_voted_sidecar);
    assert!(!unknown.clear_broadcasted_vote_sidecars);

    let mismatched_network_step = service
        .execute_lifecycle_transition(PbftManagerLifecycleTransitionRequest {
            kind: crate::pbft::manager::PbftManagerTransitionKind::ToFilter,
            target_period: 10,
            target_round: 4,
            has_network_next_voting_step: true,
            network_next_voting_step: 7,
        })
        .expect("network-step mismatch rejects");
    assert_eq!(mismatched_network_step.snapshot, before);
    assert_eq!(
        mismatched_network_step.error_code,
        "PBFT_MANAGER_TRANSITION_NETWORK_STEP_PRESENCE_MISMATCH"
    );

    drop(service);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn application_lifecycle_derives_round_advance_from_native_verified_votes() {
    let (path, storage) = temp_storage("rustaxa_consensus_native_round_advance");
    let service = PbftService::restore(storage, config(1)).expect("service restores");
    let snapshot = service.manager_snapshot();
    assert_eq!(
        service.try_advance_round().expect("empty votes derive"),
        PbftRoundAdvanceActionOutcome::NoAdvance
    );
    let source_round = snapshot.round + 2;
    let block_hash = H256::repeat_byte(0x91);
    {
        let mut votes = service.verified_votes().lock().expect("votes lock");
        let vote = crate::verified_votes::VerifiedVote::new(
            H256::repeat_byte(0x92),
            block_hash,
            ethereum_types::H160::repeat_byte(0x93),
            snapshot.period,
            source_round,
            8,
            PbftVoteType::Next,
            1,
        )
        .expect("vote is valid");
        votes
            .verified_votes_mut()
            .add_verified_vote(vote, None)
            .expect("vote inserts");
        let inserted = votes
            .verified_votes_mut()
            .insert_two_t_plus_one_voted_block(
                snapshot.period,
                source_round,
                TwoTPlusOneVotedBlockType::NextVotedBlock,
                block_hash,
                8,
            );
        assert!(inserted.inserted);
    }

    assert_eq!(
        service.try_advance_round().expect("round derives"),
        PbftRoundAdvanceActionOutcome::AdvanceTo(DetermineNewRoundOutcome {
            new_round: source_round + 1,
            source_round,
            source_kind: TwoTPlusOneVotedBlockType::NextVotedBlock,
            block_hash,
            step: 8,
        })
    );
    assert_eq!(service.manager_snapshot(), snapshot);

    drop(service);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn application_lifecycle_composes_durable_cursor_transitions() {
    let (path, storage) = temp_storage("rustaxa_consensus_native_lifecycle_actions");
    let service = PbftService::restore(storage.clone(), config(1)).expect("service restores");

    let rejected = service.reset_consensus(0).expect("invalid reset rejects");
    assert_eq!(rejected.action, PbftLifecycleAction::ResetConsensus);
    assert_eq!(rejected.status, PbftLifecycleActionStatus::Rejected);
    assert_eq!((rejected.round, rejected.step), (1, 1));
    assert_eq!(
        rejected.error_code,
        "PBFT_MANAGER_TRANSITION_INVALID_TARGET_ROUND"
    );

    let reset = service.reset_consensus(4).expect("reset commits");
    assert_eq!(reset.action, PbftLifecycleAction::ResetConsensus);
    assert_eq!(reset.status, PbftLifecycleActionStatus::Applied);
    assert_eq!((reset.round, reset.step), (4, 1));

    let filter = service.transition_to_filter().expect("filter commits");
    assert_eq!(filter.action, PbftLifecycleAction::TransitionToFilter);
    assert_eq!((filter.round, filter.step), (4, 2));

    let certify = service.transition_to_certify().expect("certify commits");
    assert_eq!(certify.action, PbftLifecycleAction::TransitionToCertify);
    assert_eq!((certify.round, certify.step), (4, 3));
    let certify_deadline = service.manager_snapshot().next_step_time_ms;

    let delayed_certify = service.delay_certify_poll().expect("certify delay commits");
    assert_eq!(
        delayed_certify.action,
        PbftLifecycleAction::DelayCertifyPoll
    );
    assert_eq!((delayed_certify.round, delayed_certify.step), (4, 3));
    assert_eq!(
        service.manager_snapshot().next_step_time_ms,
        certify_deadline + 100
    );

    let finish = service.transition_to_finish().expect("finish commits");
    assert_eq!(finish.action, PbftLifecycleAction::TransitionToFinish);
    assert_eq!((finish.round, finish.step), (4, 4));

    let polling = service
        .transition_to_finish_polling()
        .expect("finish polling commits");
    assert_eq!(
        polling.action,
        PbftLifecycleAction::TransitionToFinishPolling
    );
    assert_eq!((polling.round, polling.step), (4, 5));
    let polling_deadline = service.manager_snapshot().next_step_time_ms;

    let delayed_finish = service.delay_finish_poll().expect("finish delay commits");
    assert_eq!(delayed_finish.action, PbftLifecycleAction::DelayFinishPoll);
    assert_eq!((delayed_finish.round, delayed_finish.step), (4, 5));
    assert_eq!(
        service.manager_snapshot().next_step_time_ms,
        polling_deadline + 100
    );

    let looped = service.loop_back_finish().expect("loop back commits");
    assert_eq!(looped.action, PbftLifecycleAction::LoopBackFinish);
    assert_eq!((looped.round, looped.step), (4, 6));
    assert_eq!(storage.pbft().manager_field(0).unwrap(), Some(4));
    assert_eq!(storage.pbft().manager_field(1).unwrap(), Some(6));

    drop(service);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn service_owns_manager_status_and_cursor_persistence() {
    let (path, storage) = temp_storage("rustaxa_consensus_pbft_service_manager_persistence");
    let service = PbftService::restore(storage.clone(), config(1)).expect("service restores");

    let reset = service.apply_executed_block_reset();
    assert_eq!(reset.status, PbftManagerTransitionStorageStatus::Applied);
    assert_eq!(reset.applied_writes, 1);
    assert!(!reset.snapshot.executed_pbft_block);
    assert_eq!(storage.pbft().manager_status(0).unwrap(), Some(false));

    let next_voted = service.apply_next_voted_status(2).expect("status persists");
    assert!(next_voted.already_next_voted_value);
    assert!(!next_voted.already_next_voted_null);
    assert_eq!(storage.pbft().manager_status(2).unwrap(), Some(true));
    let before_rejected_status = service.manager_state().state.snapshot();
    assert_eq!(
        service.apply_next_voted_status(0).unwrap_err().to_string(),
        "PBFT_MANAGER_NEXT_VOTED_STATUS_UNSUPPORTED"
    );
    assert_eq!(
        service.manager_state().state.snapshot(),
        before_rejected_status
    );

    let before_cursor = service.manager_state().state.snapshot();
    let cursor = service.apply_cursor_field(0, 8).expect("round persists");
    assert_eq!((cursor.round, cursor.step), (8, before_cursor.step));
    assert_eq!(storage.pbft().manager_field(0).unwrap(), Some(8));
    let before_rejected_cursor = service.manager_state().state.snapshot();
    assert!(
        service
            .apply_cursor_field(2, 1)
            .unwrap_err()
            .to_string()
            .contains("unsupported PBFT manager cursor field")
    );
    assert_eq!(
        service.manager_state().state.snapshot(),
        before_rejected_cursor
    );

    drop(service);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn service_owns_manager_scalar_and_storage_tasks() {
    let (path, storage) = temp_storage("rustaxa_consensus_pbft_service_scalar_owner");
    let service = PbftService::restore(storage.clone(), config(1)).unwrap();

    let broadcast = service.apply_broadcast_counters(2, 3, 4, 5);
    assert_eq!(broadcast.broadcast_votes_counter, 2);
    assert_eq!(broadcast.rebroadcast_votes_counter, 3);
    assert_eq!(broadcast.broadcast_reward_votes_counter, 4);
    assert_eq!(broadcast.rebroadcast_reward_votes_counter, 5);
    assert_eq!(service.manager_snapshot(), broadcast);

    assert!(
        service
            .cached_candidate_dag_payload(&dag_service(storage.clone()), H256::repeat_byte(0x44))
            .unwrap_err()
            .to_string()
            .contains("PBFT_CANDIDATE_DAG_CACHE_MISSING")
    );

    let (block_rlp, link) = pbft_block_rlp(12, 55);
    let block_hash = link.block_hash;
    let cert = service
        .save_cert_voted_block_in_round(12, 3, block_hash, &block_rlp)
        .unwrap();
    assert!(cert.has_cert_voted_block);
    assert_eq!(cert.cert_voted_block_period, 12);
    assert_eq!(cert.cert_voted_block_round, 3);
    assert_eq!(cert.cert_voted_block_hash, block_hash);
    assert!(!service.cert_voted_block_in_round().unwrap().is_empty());
    let decoded = service
        .decoded_cert_voted_block_in_round()
        .unwrap()
        .expect("cert-voted record should exist");
    assert_eq!(decoded.round, 3);
    assert_eq!(decoded.block_rlp, block_rlp);
    assert_eq!(decoded.link, link);

    let sleep = service.plan_runtime_sleep_until_next_step(i64::MAX);
    assert!(sleep.accepted);
    assert!(!sleep.should_sleep);

    assert!(!service.load_startup_replay_period(99, true).unwrap().found);
    assert!(service.own_pillar_block_vote().unwrap().is_empty());
    assert!(
        !service
            .dag_block_period(H256::repeat_byte(0x66))
            .unwrap()
            .found
    );
    assert!(!service.pbft_block_in_db(H256::repeat_byte(0x77)).unwrap());

    drop(service);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn restarted_filter_waits_before_transition_to_certify() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let storage = Arc::new(Storage::new(Config::new(dir.path().into()))?);
    let service = PbftService::restore(storage.clone(), config(2))?;
    let final_chain = final_chain_with_pillar_voters_and_delay(storage.clone(), &[[1; 20]], 1);
    service.complete_bootstrap();
    let dag = dag_service(storage);

    service.transition_to_filter()?;
    let filter = service.manager_snapshot();
    assert!(filter.next_step_time_ms > 0);
    assert_eq!(filter.next_step_time_ms, 2 * filter.current_round_lambda_ms);
    crate::consensus_application_runtime::ConsensusApplicationRuntime::check_filter_deadline_for_test(
        crate::consensus_application_runtime::ConsensusRuntimeServices {
            pbft: &service,
            dag: &dag,
            final_chain: &final_chain,
        },
        filter.next_step_time_ms,
    )
}

#[test]
fn certify_poll_and_finish_deadline_follow_the_cacti_round_policy() -> Result<()> {
    // The reference manager uses the current round lambda before and after Cacti.
    // Cacti adds a propagation floor selected by round.
    for (fork, round, deadline) in [(2, 1, 400), (1, 1, 4_000), (1, 2, 17_000), (0, 1, 6_000)] {
        let dir = tempfile::tempdir()?;
        let storage = Arc::new(Storage::new(Config::new(dir.path().into()))?);
        let mut policy = config(fork);
        policy.block_propagation_ms = Some((4_000, 17_000));
        let service = PbftService::restore(storage.clone(), policy)?;
        let final_chain = final_chain_with_pillar_voters_and_delay(storage.clone(), &[[1; 20]], 1);
        service.complete_bootstrap();
        let dag = dag_service(storage);
        if round > 1 {
            service.reset_consensus(round)?;
        }
        service.transition_to_filter()?;
        service.transition_to_certify()?;
        for (elapsed, finish) in [(deadline - 100, false), (deadline - 99, true)] {
            let batch = crate::compose_consensus_state_action(
                &service,
                &final_chain,
                &dag,
                crate::ConsensusStateActionRequest {
                    round_elapsed_ms: elapsed,
                    finish_poll_elapsed_ms: 0,
                },
            )?;
            assert_eq!(batch.go_finish_state, finish, "fork {fork}, round {round}");
        }
        crate::consensus_application_runtime::ConsensusApplicationRuntime::check_certify_deadline_for_test(
            crate::consensus_application_runtime::ConsensusRuntimeServices { pbft: &service, dag: &dag, final_chain: &final_chain },
            deadline,
        )?;
    }
    Ok(())
}
