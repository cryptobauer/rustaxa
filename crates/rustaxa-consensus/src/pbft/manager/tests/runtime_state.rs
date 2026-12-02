//! Checks the manager lock, state snapshots, and candidate DAG cache.

use super::*;

#[test]
fn runtime_records_committed_dynamic_lambda_after_storage_acceptance() {
    let mut runtime = PbftManagerRuntime::new(restore_pbft_manager_runtime(startup_fact(1, 1)));

    let snapshot = runtime.apply_committed_dynamic_lambda(12, 1_250);
    assert_eq!(snapshot.status, PbftManagerStartupRestoreStatus::Ready);
    assert_eq!(snapshot.rounds_count_dynamic_lambda, 12);
    assert_eq!(snapshot.dynamic_lambda_ms, 1_250);
    assert_eq!(runtime.snapshot().dynamic_lambda_ms, 1_250);

    let rejected = runtime.apply_committed_dynamic_lambda(99, 0);
    assert_eq!(
        rejected.status,
        PbftManagerStartupRestoreStatus::InvalidFact
    );
    assert_eq!(rejected.error_code, "PBFT_MANAGER_DYNAMIC_LAMBDA_ZERO");
    assert_eq!(runtime.snapshot().rounds_count_dynamic_lambda, 12);
    assert_eq!(runtime.snapshot().dynamic_lambda_ms, 1_250);
}

#[test]
fn native_service_owns_manager_runtime_lock_domain() {
    let temp_dir = unique_temp_dir("rustaxa_consensus_pbft_manager_native_service");
    {
        let storage = Arc::new(
            Storage::new(Config::new(temp_dir.clone())).expect("storage should initialize"),
        );
        let runtime =
            create_pbft_manager_runtime_from_storage(storage.as_ref(), storage_startup_fact())
                .expect("runtime should restore from Rust storage");
        let chain = crate::pbft::chain::PbftChainService::restore(storage.clone())
            .expect("PBFT chain should restore");
        let service = PbftManagerService::new(runtime, storage, chain);

        {
            let mut state = service.lock();
            state.finalization_reward_votes_reset_generation = 9;
            state.runtime_session = Some(create_pbft_manager_runtime_session(fact(
                PbftManagerRuntimeStateCode::Filter,
            )));
        }

        let state = service.lock();
        assert_eq!(state.finalization_reward_votes_reset_generation, 9);
        assert!(state.runtime_session.is_some());
    }

    let _ = std::fs::remove_dir_all(temp_dir);
}

#[test]
fn runtime_snapshot_advances_only_after_committed_transition_report() {
    let mut runtime = PbftManagerRuntime::new(restore_pbft_manager_runtime(startup_fact(2, 4)));
    let before = runtime.snapshot();
    let rejected = reject_transition_plan(
        PbftManagerTransitionStatus::InvalidFact,
        PbftManagerTransitionKind::ToFilter,
        "rejected",
    );
    runtime.apply_committed_transition(&rejected);
    assert_eq!(runtime.snapshot(), before);

    let plan = plan_pbft_manager_transition(transition_fact(PbftManagerTransitionKind::ToFilter));
    runtime.apply_committed_transition(&plan);
    let after = runtime.snapshot();
    assert_eq!(after.state, PbftManagerRuntimeStateCode::Filter);
    assert_eq!(after.round, 2);
    assert_eq!(after.step, 4);
    assert_eq!(after.current_round_lambda_ms, 100);
    assert_eq!(after.next_step_time_ms, 200);
}

#[test]
fn runtime_records_committed_broadcast_counters() {
    let mut runtime = PbftManagerRuntime::new(restore_pbft_manager_runtime(startup_fact(1, 1)));

    let snapshot = runtime.apply_committed_broadcast_counters(2, 3, 4, 5);

    assert_eq!(snapshot.status, PbftManagerStartupRestoreStatus::Ready);
    assert_eq!(snapshot.broadcast_votes_counter, 2);
    assert_eq!(snapshot.rebroadcast_votes_counter, 3);
    assert_eq!(snapshot.broadcast_reward_votes_counter, 4);
    assert_eq!(snapshot.rebroadcast_reward_votes_counter, 5);

    let rejected = runtime.apply_committed_broadcast_counters(0, 1, 1, 1);
    assert_eq!(
        rejected.status,
        PbftManagerStartupRestoreStatus::InvalidFact
    );
    assert_eq!(rejected.error_code, "PBFT_MANAGER_BROADCAST_COUNTER_ZERO");
    assert_eq!(runtime.snapshot().broadcast_votes_counter, 2);

    let mut reset_fact = transition_fact(PbftManagerTransitionKind::ResetConsensus);
    reset_fact.target_round = 1;
    let reset_plan = plan_pbft_manager_transition(reset_fact);
    assert!(reset_plan.reset_broadcast_counters);
    runtime.apply_committed_transition(&reset_plan);
    let reset_snapshot = runtime.snapshot();
    assert_eq!(reset_snapshot.broadcast_votes_counter, 1);
    assert_eq!(reset_snapshot.rebroadcast_votes_counter, 1);
    assert_eq!(reset_snapshot.broadcast_reward_votes_counter, 4);
    assert_eq!(reset_snapshot.rebroadcast_reward_votes_counter, 5);
}

#[test]
fn runtime_records_committed_cert_voted_block_metadata() {
    let mut runtime = PbftManagerRuntime::new(restore_pbft_manager_runtime(startup_fact(1, 1)));
    assert!(!runtime.snapshot().has_cert_voted_block);

    let block_hash = H256::from_low_u64_be(0xC377);
    let snapshot = runtime.apply_committed_cert_voted_block(10, 2, block_hash);

    assert_eq!(snapshot.status, PbftManagerStartupRestoreStatus::Ready);
    assert!(snapshot.has_cert_voted_block);
    assert_eq!(snapshot.cert_voted_block_period, 10);
    assert_eq!(snapshot.cert_voted_block_round, 2);
    assert_eq!(snapshot.cert_voted_block_hash, block_hash);

    let rejected = runtime.apply_committed_cert_voted_block(0, 2, H256::zero());
    assert_eq!(
        rejected.status,
        PbftManagerStartupRestoreStatus::InvalidFact
    );
    assert_eq!(
        rejected.error_code,
        "PBFT_MANAGER_CERT_VOTED_METADATA_INVALID_CURSOR"
    );
    assert_eq!(runtime.snapshot().cert_voted_block_hash, block_hash);

    let mut reset_fact = transition_fact(PbftManagerTransitionKind::ResetConsensus);
    reset_fact.target_round = 1;
    let reset_plan = plan_pbft_manager_transition(reset_fact);
    assert!(reset_plan.remove_cert_voted_block);
    runtime.apply_committed_transition(&reset_plan);
    let reset_snapshot = runtime.snapshot();
    assert!(!reset_snapshot.has_cert_voted_block);
    assert_eq!(reset_snapshot.cert_voted_block_period, 0);
    assert_eq!(reset_snapshot.cert_voted_block_round, 0);
    assert_eq!(reset_snapshot.cert_voted_block_hash, H256::zero());
}

#[test]
fn runtime_owns_cached_candidate_dag_payload_lifecycle() {
    let mut runtime = PbftManagerRuntime::new(restore_pbft_manager_runtime(startup_fact(1, 1)));
    let first_anchor = H256::from_low_u64_be(0xDA60);
    let second_anchor = H256::from_low_u64_be(0xDA61);

    assert!(!runtime.has_cached_anchor_dag_order(first_anchor));

    let first_payload = empty_candidate_dag_payload(11);
    let record_snapshot = runtime.cache_candidate_dag_payload(first_anchor, first_payload.clone());
    assert_eq!(
        record_snapshot.status,
        PbftManagerStartupRestoreStatus::Ready
    );
    assert!(runtime.has_cached_anchor_dag_order(first_anchor));
    assert!(!runtime.has_cached_anchor_dag_order(second_anchor));
    assert_eq!(
        runtime.cached_candidate_dag_payload(first_anchor),
        Some(first_payload)
    );

    runtime.cache_candidate_dag_payload(second_anchor, empty_candidate_dag_payload(11));
    assert!(runtime.has_cached_anchor_dag_order(first_anchor));
    assert!(runtime.has_cached_anchor_dag_order(second_anchor));
    assert_eq!(runtime.cached_anchor_dag_order_count(), 2);

    let clear_snapshot = runtime.clear_cached_anchor_dag_order();
    assert_eq!(
        clear_snapshot.status,
        PbftManagerStartupRestoreStatus::Ready
    );
    assert_eq!(runtime.cached_anchor_dag_order_count(), 0);
    assert!(!runtime.has_cached_anchor_dag_order(first_anchor));
    assert!(!runtime.has_cached_anchor_dag_order(second_anchor));
}

#[test]
fn runtime_snapshot_records_committed_executed_block_reset() {
    let mut runtime = PbftManagerRuntime::new(restore_pbft_manager_runtime(startup_fact(2, 4)));
    assert!(runtime.snapshot().executed_pbft_block);

    runtime.apply_committed_executed_block_reset();
    let after = runtime.snapshot();

    assert_eq!(after.status, PbftManagerStartupRestoreStatus::Ready);
    assert!(!after.executed_pbft_block);
    assert!(after.error_code.is_empty());
}

#[test]
fn runtime_snapshot_records_finalization_executed_status_from_intent() {
    let mut runtime = PbftManagerRuntime::new(restore_pbft_manager_runtime(startup_fact(2, 4)));
    runtime.apply_committed_executed_block_reset();

    let after = runtime.apply_committed_finalization_executed_status(true);

    assert_eq!(after.status, PbftManagerStartupRestoreStatus::Ready);
    assert!(after.executed_pbft_block);
    assert!(after.error_code.is_empty());
}

#[test]
fn runtime_rejects_unneeded_network_step_without_mutation() {
    let runtime = PbftManagerRuntime::new(restore_pbft_manager_runtime(startup_fact(1, 1)));
    let before = runtime.snapshot();

    let plan = runtime.plan_lifecycle_transition(PbftManagerLifecycleTransitionRequest {
        kind: PbftManagerTransitionKind::ToFilter,
        target_period: before.period,
        target_round: before.round,
        has_network_next_voting_step: true,
        network_next_voting_step: 7,
    });

    assert_eq!(plan.status, PbftManagerTransitionStatus::InvalidFact);
    assert_eq!(
        plan.error_code,
        "PBFT_MANAGER_TRANSITION_NETWORK_STEP_PRESENCE_MISMATCH"
    );
    assert_eq!(runtime.snapshot(), before);
}
