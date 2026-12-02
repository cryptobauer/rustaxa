//! Checks restart and replay of the manager finalization cursor.

use super::*;

#[test]
fn finalization_start_resume_missing_primary_clears_runtime() {
    let (path, manager, dag) =
        finalization_sortition_services("pbft_manager_finalization_start_resume_missing");
    let write_set = finalization_sortition_write_set(
        1,
        false,
        finalization_period_data(H256::repeat_byte(4), 0, &[]),
    );
    let mut runtime = manager.lock();

    let boundary = runtime
        .start_finalization_executor(
            &dag,
            &RewardVoteResetStageStub,
            PbftFinalizationExecutorStartRequest {
                plan: finalization_start_plan(write_set),
                mode: PbftFinalizationExecutorStartMode::Resume {
                    final_chain_last_block: 0,
                },
            },
        )
        .expect("missing durable facts produce a rejected resume boundary");

    assert_eq!(
        boundary.next_step.runtime_status,
        PbftFinalizationRuntimeStatus::RejectedPlan
    );
    assert_eq!(
        boundary.next_step.error_code,
        "PBFT_FINALIZE_RESUME_NOT_PERSISTED"
    );
    assert!(runtime.finalization_runtime_session.is_none());
    assert!(runtime.finalization_runtime_plan.is_none());
    assert!(runtime.finalization_sortition_commit_request.is_none());
    assert_eq!(runtime.finalization_reward_votes_reset_generation, 0);

    drop(runtime);
    drop(manager);
    drop(dag);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalization_start_resume_authenticates_reset_generation() {
    let (path, manager, dag) =
        finalization_sortition_services("pbft_manager_finalization_start_resume_generation");
    let mut write_set = finalization_sortition_write_set(
        1,
        false,
        finalization_period_data(H256::repeat_byte(4), 0, &[]),
    );
    write_set.pbft_head_payload = vec![0xde, 0xad, 0xbe, 0xef];
    let plan = finalization_start_plan(write_set);
    let mut runtime = manager.lock();
    runtime
        .start_finalization_executor(
            &dag,
            &RewardVoteResetStageStub,
            PbftFinalizationExecutorStartRequest {
                plan: plan.clone(),
                mode: PbftFinalizationExecutorStartMode::Fresh {
                    primary_stages: vec![PbftFinalizationStorageWriteStage::default()],
                    sync: false,
                },
            },
        )
        .expect("fresh primary storage persists");

    let generation = commit_reward_votes_reset_generation(&runtime);
    runtime.finalization_reward_votes_reset_generation = generation;
    let mut resume_plan = plan.clone();
    resume_plan.cleanup.reset_reward_votes = true;
    resume_plan.storage_write_intent.reset_reward_votes = true;
    let matching = runtime
        .start_finalization_executor(
            &dag,
            &RewardVoteResetStageStub,
            PbftFinalizationExecutorStartRequest {
                plan: resume_plan.clone(),
                mode: PbftFinalizationExecutorStartMode::Resume {
                    final_chain_last_block: 0,
                },
            },
        )
        .expect("matching generation resumes");
    assert_eq!(
        matching.next_step.action,
        Some(PbftFinalizationRuntimeAction::CommitRewardVotesResetRuntime)
    );
    assert_eq!(
        runtime.finalization_reward_votes_reset_generation,
        generation
    );

    runtime.finalization_reward_votes_reset_generation = generation + 1;
    let stale = runtime
        .start_finalization_executor(
            &dag,
            &RewardVoteResetStageStub,
            PbftFinalizationExecutorStartRequest {
                plan: resume_plan,
                mode: PbftFinalizationExecutorStartMode::Resume {
                    final_chain_last_block: 0,
                },
            },
        )
        .expect("stale generation still resumes without reset authority");
    assert_eq!(
        stale.next_step.action,
        Some(PbftFinalizationRuntimeAction::FinalizeFinalChain)
    );
    assert_eq!(runtime.finalization_reward_votes_reset_generation, 0);

    drop(runtime);
    drop(manager);
    drop(dag);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalization_start_resume_replays_durable_sortition_change() {
    let (path, manager, dag) = finalization_sortition_services_with_interval(
        "pbft_manager_finalization_start_resume_sortition",
        1,
    );
    let mut write_set = finalization_sortition_write_set(
        1,
        false,
        finalization_period_data(H256::repeat_byte(4), 3, &[2, 4]),
    );
    write_set.pbft_head_payload = vec![0xde, 0xad, 0xbe, 0xef];
    let plan = finalization_start_plan(write_set);
    let mut runtime = manager.lock();

    let fresh = runtime
        .start_finalization_executor(
            &dag,
            &RewardVoteResetStageStub,
            PbftFinalizationExecutorStartRequest {
                plan: plan.clone(),
                mode: PbftFinalizationExecutorStartMode::Fresh {
                    primary_stages: vec![PbftFinalizationStorageWriteStage::default()],
                    sync: false,
                },
            },
        )
        .expect("fresh primary storage persists sortition change");
    assert_eq!(
        fresh.next_step.action,
        Some(PbftFinalizationRuntimeAction::CommitSortitionRuntime)
    );
    assert!(
        runtime
            .finalization_sortition_commit_request
            .and_then(|request| request.expected_change)
            .is_some()
    );

    let resumed = runtime
        .start_finalization_executor(
            &dag,
            &RewardVoteResetStageStub,
            PbftFinalizationExecutorStartRequest {
                plan,
                mode: PbftFinalizationExecutorStartMode::Resume {
                    final_chain_last_block: 0,
                },
            },
        )
        .expect("durable sortition change authenticates resume");
    assert_eq!(
        resumed.next_step.action,
        Some(PbftFinalizationRuntimeAction::CommitSortitionRuntime)
    );

    let advanced = runtime
        .advance_finalization_sortition_commit(&dag, resumed.next_step.action_index)
        .expect("authenticated sortition request publishes");
    assert_eq!(
        advanced.action,
        Some(PbftFinalizationRuntimeAction::FinalizeFinalChain)
    );
    assert!(runtime.finalization_sortition_commit_request.is_none());

    drop(runtime);
    drop(manager);
    drop(dag);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalization_start_resume_rejects_sortition_preview_without_durable_match() {
    let (path, manager, dag) = finalization_sortition_services_with_interval(
        "pbft_manager_finalization_start_resume_sortition_mismatch",
        1,
    );
    let mut write_set = finalization_sortition_write_set(
        1,
        false,
        finalization_period_data(H256::repeat_byte(4), 3, &[2, 4]),
    );
    write_set.pbft_head_payload = vec![0xde, 0xad, 0xbe, 0xef];
    let plan = finalization_start_plan(write_set);
    let mut runtime = manager.lock();
    runtime
        .start_finalization_executor(
            &dag,
            &RewardVoteResetStageStub,
            PbftFinalizationExecutorStartRequest {
                plan: plan.clone(),
                mode: PbftFinalizationExecutorStartMode::Fresh {
                    primary_stages: vec![PbftFinalizationStorageWriteStage::default()],
                    sync: false,
                },
            },
        )
        .expect("fresh primary storage persists sortition change");
    let request = runtime
        .finalization_sortition_commit_request
        .as_mut()
        .expect("sortition preview retained");
    request
        .expected_change
        .as_mut()
        .expect("interval emits change")
        .threshold_upper ^= 1;

    let resumed = runtime
        .start_finalization_executor(
            &dag,
            &RewardVoteResetStageStub,
            PbftFinalizationExecutorStartRequest {
                plan,
                mode: PbftFinalizationExecutorStartMode::Resume {
                    final_chain_last_block: 0,
                },
            },
        )
        .expect("mismatched preview resumes without sortition authority");
    assert_eq!(
        resumed.next_step.action,
        Some(PbftFinalizationRuntimeAction::FinalizeFinalChain)
    );
    assert!(runtime.finalization_sortition_commit_request.is_none());

    drop(runtime);
    drop(manager);
    drop(dag);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalization_start_full_restart_does_not_replay_sortition_change() {
    let (path, manager, dag) = finalization_sortition_services_with_interval(
        "pbft_manager_finalization_start_restart_sortition",
        1,
    );
    let mut write_set = finalization_sortition_write_set(
        1,
        false,
        finalization_period_data(H256::repeat_byte(4), 3, &[2, 4]),
    );
    write_set.pbft_head_payload = vec![0xde, 0xad, 0xbe, 0xef];
    let plan = finalization_start_plan(write_set);
    let mut runtime = manager.lock();
    runtime
        .start_finalization_executor(
            &dag,
            &RewardVoteResetStageStub,
            PbftFinalizationExecutorStartRequest {
                plan: plan.clone(),
                mode: PbftFinalizationExecutorStartMode::Fresh {
                    primary_stages: vec![PbftFinalizationStorageWriteStage::default()],
                    sync: false,
                },
            },
        )
        .expect("fresh primary storage persists sortition change");
    let storage = runtime.storage.clone();
    drop(runtime);
    drop(manager);
    drop(dag);

    let (restarted_manager, restarted_dag) =
        finalization_sortition_services_from_storage(storage, 1);
    let mut restarted = restarted_manager.lock();
    let resumed = restarted
        .start_finalization_executor(
            &restarted_dag,
            &RewardVoteResetStageStub,
            PbftFinalizationExecutorStartRequest {
                plan,
                mode: PbftFinalizationExecutorStartMode::Resume {
                    final_chain_last_block: 0,
                },
            },
        )
        .expect("full restart resumes from durable tail only");
    assert_eq!(
        resumed.next_step.action,
        Some(PbftFinalizationRuntimeAction::FinalizeFinalChain)
    );
    assert!(restarted.finalization_sortition_commit_request.is_none());

    drop(restarted);
    drop(restarted_manager);
    drop(restarted_dag);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalization_start_resume_excludes_sortition_preview_without_durable_change() {
    let (path, manager, dag) = finalization_sortition_services(
        "pbft_manager_finalization_start_resume_sortition_no_change",
    );
    let mut write_set = finalization_sortition_write_set(
        1,
        false,
        finalization_period_data(H256::repeat_byte(4), 3, &[2, 4]),
    );
    write_set.pbft_head_payload = vec![0xde, 0xad, 0xbe, 0xef];
    let plan = finalization_start_plan(write_set);
    let mut runtime = manager.lock();
    runtime
        .start_finalization_executor(
            &dag,
            &RewardVoteResetStageStub,
            PbftFinalizationExecutorStartRequest {
                plan: plan.clone(),
                mode: PbftFinalizationExecutorStartMode::Fresh {
                    primary_stages: vec![PbftFinalizationStorageWriteStage::default()],
                    sync: false,
                },
            },
        )
        .expect("fresh primary storage retains no-change preview");
    assert!(
        runtime
            .finalization_sortition_commit_request
            .is_some_and(|request| request.expected_change.is_none())
    );

    let resumed = runtime
        .start_finalization_executor(
            &dag,
            &RewardVoteResetStageStub,
            PbftFinalizationExecutorStartRequest {
                plan,
                mode: PbftFinalizationExecutorStartMode::Resume {
                    final_chain_last_block: 0,
                },
            },
        )
        .expect("no-change preview resumes without replay authority");
    assert_eq!(
        resumed.next_step.action,
        Some(PbftFinalizationRuntimeAction::FinalizeFinalChain)
    );
    assert!(runtime.finalization_sortition_commit_request.is_none());

    drop(runtime);
    drop(manager);
    drop(dag);
    let _ = std::fs::remove_dir_all(path);
}
