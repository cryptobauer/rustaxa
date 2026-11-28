//! Checks starting finalization and rejecting invalid write stages.

use super::*;

#[test]
fn finalization_start_fresh_applies_primary_and_retains_external_boundary() {
    let (path, manager, dag) =
        finalization_sortition_services("pbft_manager_finalization_start_fresh");
    let mut write_set = finalization_sortition_write_set(
        1,
        false,
        finalization_period_data(H256::repeat_byte(4), 3, &[2, 4]),
    );
    write_set.pbft_head_payload = vec![0xde, 0xad, 0xbe, 0xef];
    let expected_period_data = write_set.period_data_rlp.clone();
    let mut runtime = manager.lock();

    let boundary = runtime
        .start_finalization_executor(
            &dag,
            &RewardVoteResetStageStub,
            PbftFinalizationExecutorStartRequest {
                plan: finalization_start_plan(write_set),
                mode: PbftFinalizationExecutorStartMode::Fresh {
                    primary_stages: vec![PbftFinalizationStorageWriteStage::default()],
                    sync: false,
                },
            },
        )
        .expect("fresh finalization start succeeds");

    assert_eq!(
        boundary.next_step.action,
        Some(PbftFinalizationRuntimeAction::CommitSortitionRuntime)
    );
    assert!(runtime.finalization_runtime_session.is_some());
    assert!(runtime.finalization_runtime_plan.is_some());
    assert!(runtime.finalization_sortition_commit_request.is_some());
    assert_eq!(
        runtime
            .storage
            .period()
            .data_raw(1)
            .expect("primary period data reads"),
        expected_period_data
    );

    drop(runtime);
    drop(manager);
    drop(dag);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalization_start_rejects_caller_sortition_and_clears_runtime() {
    let (path, manager, dag) =
        finalization_sortition_services("pbft_manager_finalization_start_sortition_reject");
    let write_set = finalization_sortition_write_set(
        1,
        false,
        finalization_period_data(H256::repeat_byte(4), 0, &[]),
    );
    let mut runtime = manager.lock();
    let error = runtime
        .start_finalization_executor(
            &dag,
            &RewardVoteResetStageStub,
            PbftFinalizationExecutorStartRequest {
                plan: finalization_start_plan(write_set),
                mode: PbftFinalizationExecutorStartMode::Fresh {
                    primary_stages: vec![PbftFinalizationStorageWriteStage {
                        stage: 3,
                        has_sortition_params_change: true,
                        sortition_params_change_period: 1,
                        sortition_params_change_interval_efficiency: 5_000,
                        sortition_params_change_threshold_upper: 1_100,
                        ..Default::default()
                    }],
                    sync: false,
                },
            },
        )
        .expect_err("caller-owned sortition stage rejects");

    assert_eq!(
        error.to_string(),
        "PBFT_FINALIZE_SORTITION_STAGE_CALLER_OWNED"
    );
    assert!(runtime.finalization_runtime_session.is_none());
    assert!(runtime.finalization_runtime_plan.is_none());
    assert!(runtime.finalization_sortition_commit_request.is_none());
    assert_eq!(runtime.finalization_reward_votes_reset_generation, 0);
    assert!(
        runtime
            .storage
            .period()
            .data_raw(1)
            .expect("rejected period data reads")
            .is_empty()
    );

    drop(runtime);
    drop(manager);
    drop(dag);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalization_start_rejects_caller_reward_stage_and_clears_runtime() {
    let (path, manager, dag) =
        finalization_sortition_services("pbft_manager_finalization_start_reward_reject");
    let write_set = finalization_sortition_write_set(
        1,
        false,
        finalization_period_data(H256::repeat_byte(4), 0, &[]),
    );
    let mut runtime = manager.lock();
    let error = runtime
        .start_finalization_executor(
            &dag,
            &RewardVoteResetStageStub,
            PbftFinalizationExecutorStartRequest {
                plan: finalization_start_plan(write_set),
                mode: PbftFinalizationExecutorStartMode::Fresh {
                    primary_stages: vec![PbftFinalizationStorageWriteStage {
                        stage: 4,
                        has_reward_votes_reset: true,
                        reward_votes_bundle_rlp: vec![0xc1, 0x01],
                        ..Default::default()
                    }],
                    sync: false,
                },
            },
        )
        .expect_err("caller-owned reward stage rejects");

    assert_eq!(
        error.to_string(),
        "PBFT_FINALIZE_REWARD_VOTES_STAGE_CALLER_OWNED"
    );
    assert!(runtime.finalization_runtime_session.is_none());
    assert!(runtime.finalization_runtime_plan.is_none());
    assert!(runtime.finalization_sortition_commit_request.is_none());
    assert_eq!(runtime.finalization_reward_votes_reset_generation, 0);
    assert!(
        runtime
            .storage
            .period()
            .data_raw(1)
            .expect("rejected period data reads")
            .is_empty()
    );

    drop(runtime);
    drop(manager);
    drop(dag);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalization_start_holds_reward_guard_through_primary_commit() {
    let (path, manager, dag) =
        finalization_sortition_services("pbft_manager_finalization_reward_guard_commit");
    let storage = manager.lock().storage.clone();
    let storage_guard = storage.lock_extra_reward_votes().unwrap();
    let mut write_set = finalization_sortition_write_set(
        1,
        false,
        finalization_period_data(H256::repeat_byte(4), 0, &[]),
    );
    write_set.pbft_head_payload = vec![0xde, 0xad, 0xbe, 0xef];
    write_set.reset_reward_votes = true;
    write_set.reward_vote_period = 1;
    write_set.reward_vote_round = 2;
    write_set.reward_vote_step = 3;
    write_set.reward_vote_block_hash = H256::repeat_byte(7);
    let mut plan = finalization_start_plan(write_set);
    plan.cleanup.reset_reward_votes = true;
    let (prepared_tx, prepared_rx) = std::sync::mpsc::channel();
    let (dropped_tx, dropped_rx) = std::sync::mpsc::channel();
    let port = BlockingRewardVoteResetStagePort {
        prepared: prepared_tx,
        dropped: dropped_tx,
    };
    let manager = Arc::new(manager);
    let dag = Arc::new(dag);
    let worker_manager = manager.clone();
    let worker_dag = dag.clone();
    let worker = std::thread::spawn(move || {
        let mut runtime = worker_manager.lock();
        runtime.start_finalization_executor(
            worker_dag.as_ref(),
            &port,
            PbftFinalizationExecutorStartRequest {
                plan,
                mode: PbftFinalizationExecutorStartMode::Fresh {
                    primary_stages: vec![PbftFinalizationStorageWriteStage::default()],
                    sync: false,
                },
            },
        )
    });

    prepared_rx
        .recv_timeout(std::time::Duration::from_secs(1))
        .expect("reward stage prepares before storage lock");
    assert!(
        dropped_rx
            .recv_timeout(std::time::Duration::from_millis(50))
            .is_err(),
        "reward guard must remain held while primary storage is blocked"
    );
    drop(storage_guard);
    worker
        .join()
        .expect("finalization worker joins")
        .expect("primary storage commits");
    dropped_rx
        .recv_timeout(std::time::Duration::from_secs(1))
        .expect("reward guard drops after primary storage commit");

    drop(manager);
    drop(dag);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalization_start_primary_rejection_discards_prepared_sortition() {
    let (path, manager, dag) =
        finalization_sortition_services("pbft_manager_finalization_start_primary_reject");
    let write_set = finalization_sortition_write_set(
        1,
        false,
        finalization_period_data(H256::repeat_byte(4), 0, &[]),
    );
    let sortition_before = {
        let sortition = dag.lock_sortition().expect("sortition locks");
        (
            sortition.current_params(),
            sortition.params_changes().clone(),
        )
    };
    let mut runtime = manager.lock();

    let boundary = runtime
        .start_finalization_executor(
            &dag,
            &RewardVoteResetStageStub,
            PbftFinalizationExecutorStartRequest {
                plan: finalization_start_plan(write_set),
                mode: PbftFinalizationExecutorStartMode::Fresh {
                    primary_stages: vec![PbftFinalizationStorageWriteStage::default()],
                    sync: false,
                },
            },
        )
        .expect("primary rejection returns a terminal boundary");

    assert_eq!(
        boundary.next_step.runtime_status,
        PbftFinalizationRuntimeStatus::ActionFailed
    );
    assert_eq!(
        boundary.error_code,
        "PBFT_FINALIZE_PRIMARY_STORAGE_REJECTED"
    );
    assert!(runtime.finalization_runtime_session.is_none());
    assert!(runtime.finalization_runtime_plan.is_none());
    assert!(runtime.finalization_sortition_commit_request.is_none());
    assert_eq!(runtime.finalization_reward_votes_reset_generation, 0);
    assert!(
        runtime
            .storage
            .period()
            .data_raw(1)
            .expect("rejected period data reads")
            .is_empty()
    );
    drop(runtime);

    let sortition_after = {
        let sortition = dag.lock_sortition().expect("sortition locks");
        (
            sortition.current_params(),
            sortition.params_changes().clone(),
        )
    };
    assert_eq!(sortition_after, sortition_before);

    drop(manager);
    drop(dag);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalization_start_unknown_mode_clears_stale_runtime() {
    let (path, manager, dag) =
        finalization_sortition_services("pbft_manager_finalization_start_unknown");
    let write_set = finalization_sortition_write_set(
        1,
        false,
        finalization_period_data(H256::repeat_byte(4), 0, &[]),
    );
    let mut runtime = manager.lock();
    install_owned_finalization_runtime(
        &mut runtime,
        write_set.clone(),
        empty_finalization_cleanup(),
        false,
        Some(vec![PbftFinalizationRuntimeAction::UpdatePbftChain]),
    );
    runtime.finalization_reward_votes_reset_generation = 99;
    let error = runtime
        .start_finalization_executor(
            &dag,
            &RewardVoteResetStageStub,
            PbftFinalizationExecutorStartRequest {
                plan: finalization_start_plan(write_set),
                mode: PbftFinalizationExecutorStartMode::Unknown,
            },
        )
        .expect_err("unknown start mode fails closed");

    assert_eq!(error.to_string(), "PBFT_FINALIZE_EXECUTOR_UNKNOWN_MODE");
    assert!(runtime.finalization_runtime_session.is_none());
    assert!(runtime.finalization_runtime_plan.is_none());
    assert!(runtime.finalization_sortition_commit_request.is_none());
    assert_eq!(runtime.finalization_reward_votes_reset_generation, 0);

    drop(runtime);
    drop(manager);
    drop(dag);
    let _ = std::fs::remove_dir_all(path);
}
