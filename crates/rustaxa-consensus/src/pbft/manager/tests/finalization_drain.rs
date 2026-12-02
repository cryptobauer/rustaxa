//! Checks the native finalization drain and its publication boundaries.

use super::*;

#[test]
fn finalization_owned_drain_updates_chain_and_clears_anchor_cache() {
    let (path, manager, _dag) = finalization_sortition_services("pbft_manager_owned_drain_chain");
    let write_set = finalization_sortition_write_set(
        1,
        false,
        finalization_period_data(H256::repeat_byte(4), 0, &[]),
    );
    let mut runtime = manager.lock();
    runtime
        .state
        .cache_candidate_dag_payload(H256::repeat_byte(42), empty_candidate_dag_payload(1));
    install_owned_finalization_runtime(
        &mut runtime,
        write_set.clone(),
        PbftFinalizationCleanupIntent {
            update_pbft_chain: true,
            clear_anchor_dag_cache: true,
            finalize_final_chain: true,
            ..empty_finalization_cleanup()
        },
        false,
        Some(vec![
            PbftFinalizationRuntimeAction::UpdatePbftChain,
            PbftFinalizationRuntimeAction::ClearAnchorDagCache,
            PbftFinalizationRuntimeAction::FinalizeFinalChain,
        ]),
    );

    let drained = runtime
        .drain_finalization_owned_actions()
        .expect("owned chain/cache drain succeeds");

    assert!(drained.cleared_anchor_dag_cache);
    assert!(drained.has_snapshot);
    assert_eq!(
        drained.next_step.action,
        Some(PbftFinalizationRuntimeAction::FinalizeFinalChain)
    );
    assert_eq!(runtime.state.cached_anchor_dag_order_count(), 0);
    let head = runtime
        .chain
        .read()
        .expect("PBFT chain lock remains healthy")
        .state
        .head();
    assert_eq!(head.size, 1);
    assert_eq!(head.last_pbft_block_hash, write_set.pbft_block_hash);
    assert_eq!(
        head.last_non_null_pbft_dag_anchor_hash,
        write_set.anchor_hash
    );

    drop(runtime);
    drop(manager);
    drop(_dag);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalization_owned_drain_persists_and_publishes_dynamic_lambda() {
    let (path, manager, _dag) =
        finalization_sortition_services("pbft_manager_owned_drain_dynamic_lambda");
    let mut write_set = finalization_sortition_write_set(
        1,
        false,
        finalization_period_data(H256::repeat_byte(4), 0, &[]),
    );
    write_set.apply_dynamic_lambda_update = true;
    write_set.persist_period_lambda = true;
    write_set.period_lambda = 1_500;
    write_set.rounds_count_dynamic_lambda = 12;
    write_set.dynamic_lambda = 1_250;
    let mut runtime = manager.lock();
    install_owned_finalization_runtime(
        &mut runtime,
        write_set.clone(),
        PbftFinalizationCleanupIntent {
            finalize_final_chain: true,
            ..empty_finalization_cleanup()
        },
        false,
        Some(vec![
            PbftFinalizationRuntimeAction::ApplyDynamicLambda,
            PbftFinalizationRuntimeAction::FinalizeFinalChain,
        ]),
    );

    let drained = runtime
        .drain_finalization_owned_actions()
        .expect("owned dynamic-lambda drain succeeds");

    assert!(drained.has_snapshot);
    assert_eq!(
        drained.next_step.action,
        Some(PbftFinalizationRuntimeAction::FinalizeFinalChain)
    );
    assert_eq!(
        runtime
            .storage
            .metadata()
            .period_lambda(1, false)
            .expect("period lambda reads"),
        Some(1_500)
    );
    assert_eq!(
        runtime
            .storage
            .metadata()
            .rounds_count_dynamic_lambda()
            .expect("dynamic-lambda rounds read"),
        12
    );
    let snapshot = runtime.state.snapshot();
    assert_eq!(snapshot.rounds_count_dynamic_lambda, 12);
    assert_eq!(snapshot.dynamic_lambda_ms, 1_250);

    install_owned_finalization_runtime(
        &mut runtime,
        write_set,
        PbftFinalizationCleanupIntent {
            finalize_final_chain: true,
            ..empty_finalization_cleanup()
        },
        false,
        Some(vec![
            PbftFinalizationRuntimeAction::ApplyDynamicLambda,
            PbftFinalizationRuntimeAction::FinalizeFinalChain,
        ]),
    );
    let replay = runtime
        .drain_finalization_owned_actions()
        .expect("idempotent dynamic-lambda replay succeeds");
    assert_eq!(
        replay.next_step.action,
        Some(PbftFinalizationRuntimeAction::FinalizeFinalChain)
    );

    drop(runtime);
    drop(manager);
    drop(_dag);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalization_owned_drain_replays_executed_status_tail() {
    let (path, manager, _dag) =
        finalization_sortition_services("pbft_manager_owned_drain_executed");
    let mut write_set = finalization_sortition_write_set(
        1,
        false,
        finalization_period_data(H256::repeat_byte(4), 0, &[]),
    );
    write_set.persist_executed_pbft_status = true;
    write_set.executed_pbft_status = true;
    let mut runtime = manager.lock();
    install_owned_finalization_runtime(
        &mut runtime,
        write_set,
        empty_finalization_cleanup(),
        true,
        Some(vec![
            PbftFinalizationRuntimeAction::PersistExecutedStatus,
            PbftFinalizationRuntimeAction::SetExecutedFlag,
        ]),
    );

    let drained = runtime
        .drain_finalization_owned_actions()
        .expect("owned executed-status tail succeeds");

    assert!(drained.has_snapshot);
    assert!(drained.next_step.complete);
    assert_eq!(
        drained.next_step.runtime_status,
        PbftFinalizationRuntimeStatus::Complete
    );
    assert_eq!(
        runtime
            .storage
            .pbft()
            .manager_status(PBFT_MGR_STATUS_EXECUTED_BLOCK)
            .expect("executed status reads"),
        Some(true)
    );
    assert!(runtime.state.snapshot().executed_pbft_block);

    drop(runtime);
    drop(manager);
    drop(_dag);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalization_owned_drain_stops_around_final_chain_boundary() {
    let (path, manager, _dag) =
        finalization_sortition_services("pbft_manager_owned_drain_final_chain_boundary");
    let mut write_set = finalization_sortition_write_set(
        1,
        false,
        finalization_period_data(H256::repeat_byte(4), 0, &[]),
    );
    write_set.persist_executed_pbft_status = true;
    write_set.executed_pbft_status = true;
    let mut runtime = manager.lock();
    install_owned_finalization_runtime(
        &mut runtime,
        write_set,
        PbftFinalizationCleanupIntent {
            clear_anchor_dag_cache: true,
            finalize_final_chain: true,
            advance_period: true,
            ..empty_finalization_cleanup()
        },
        true,
        Some(vec![
            PbftFinalizationRuntimeAction::ClearAnchorDagCache,
            PbftFinalizationRuntimeAction::FinalizeFinalChain,
            PbftFinalizationRuntimeAction::PersistExecutedStatus,
            PbftFinalizationRuntimeAction::SetExecutedFlag,
            PbftFinalizationRuntimeAction::AdvancePeriod,
        ]),
    );

    let before_external = runtime
        .drain_finalization_owned_actions()
        .expect("pre-FinalChain owned actions drain");
    assert_eq!(
        before_external.next_step.action,
        Some(PbftFinalizationRuntimeAction::FinalizeFinalChain)
    );
    assert_eq!(
        runtime
            .storage
            .pbft()
            .manager_status(PBFT_MGR_STATUS_EXECUTED_BLOCK)
            .expect("executed status reads"),
        None
    );

    let session = runtime
        .finalization_runtime_session
        .take()
        .expect("finalization session remains active");
    runtime.finalization_runtime_session = Some(
        crate::pbft::finalization::report_pbft_finalization_runtime_action(
            session,
            crate::pbft::finalization::PbftFinalizationRuntimeActionResult {
                action: PbftFinalizationRuntimeAction::FinalizeFinalChain,
                success: true,
                status: 0,
                error_code: String::new(),
            },
        ),
    );
    let after_external = runtime
        .drain_finalization_owned_actions()
        .expect("post-FinalChain owned actions drain");
    assert_eq!(
        after_external.next_step.action,
        Some(PbftFinalizationRuntimeAction::AdvancePeriod)
    );
    assert_eq!(
        runtime
            .storage
            .pbft()
            .manager_status(PBFT_MGR_STATUS_EXECUTED_BLOCK)
            .expect("executed status reads"),
        Some(true)
    );
    assert!(runtime.state.snapshot().executed_pbft_block);

    drop(runtime);
    drop(manager);
    drop(_dag);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalization_owned_drain_reports_rejected_storage_action() {
    let (path, manager, _dag) =
        finalization_sortition_services("pbft_manager_owned_drain_rejected");
    let write_set = finalization_sortition_write_set(
        1,
        false,
        finalization_period_data(H256::repeat_byte(4), 0, &[]),
    );
    let mut runtime = manager.lock();
    install_owned_finalization_runtime(
        &mut runtime,
        write_set,
        empty_finalization_cleanup(),
        false,
        Some(vec![PbftFinalizationRuntimeAction::PersistExecutedStatus]),
    );

    let drained = runtime
        .drain_finalization_owned_actions()
        .expect("rejected owned storage action reports through the runtime");

    assert_eq!(
        drained.next_step.runtime_status,
        PbftFinalizationRuntimeStatus::ActionFailed
    );
    assert!(!drained.next_step.complete);
    assert_eq!(
        drained.error_code,
        "PBFT_FINALIZE_EXECUTED_STATUS_STORAGE_REJECTED"
    );

    drop(runtime);
    drop(manager);
    drop(_dag);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalization_owned_drain_reports_missing_session() {
    let (path, manager, _dag) =
        finalization_sortition_services("pbft_manager_owned_drain_missing_session");
    let write_set = finalization_sortition_write_set(
        1,
        false,
        finalization_period_data(H256::repeat_byte(4), 0, &[]),
    );
    let mut runtime = manager.lock();
    install_owned_finalization_runtime(
        &mut runtime,
        write_set,
        empty_finalization_cleanup(),
        false,
        Some(vec![PbftFinalizationRuntimeAction::UpdatePbftChain]),
    );
    runtime.finalization_runtime_session = None;

    let drained = runtime
        .drain_finalization_owned_actions()
        .expect("missing session reports through the runtime contract");

    assert_eq!(
        drained.next_step.runtime_status,
        PbftFinalizationRuntimeStatus::ActionMismatch
    );
    assert!(!drained.next_step.has_action);
    assert_eq!(
        drained.next_step.error_code,
        "PBFT_FINALIZE_RUNTIME_SESSION_NOT_STARTED"
    );
    assert!(drained.error_code.is_empty());

    drop(runtime);
    drop(manager);
    drop(_dag);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalization_owned_drain_rejects_chain_projection_without_publication() {
    let (path, manager, _dag) =
        finalization_sortition_services("pbft_manager_owned_drain_chain_rejected");
    let write_set = finalization_sortition_write_set(
        2,
        false,
        finalization_period_data(H256::repeat_byte(4), 0, &[]),
    );
    let mut runtime = manager.lock();
    let original_head = runtime
        .chain
        .read()
        .expect("PBFT chain lock remains healthy")
        .state
        .head();
    install_owned_finalization_runtime(
        &mut runtime,
        write_set,
        PbftFinalizationCleanupIntent {
            update_pbft_chain: true,
            ..empty_finalization_cleanup()
        },
        false,
        Some(vec![PbftFinalizationRuntimeAction::UpdatePbftChain]),
    );

    let drained = runtime
        .drain_finalization_owned_actions()
        .expect("invalid chain projection reports through the runtime");

    assert_eq!(
        drained.next_step.runtime_status,
        PbftFinalizationRuntimeStatus::ActionFailed
    );
    assert_eq!(drained.error_code, "PBFT_FINALIZE_CHAIN_LIVE_REJECTED");
    assert_eq!(
        runtime
            .chain
            .read()
            .expect("PBFT chain lock remains healthy")
            .state
            .head(),
        original_head
    );

    drop(runtime);
    drop(manager);
    drop(_dag);
    let _ = std::fs::remove_dir_all(path);
}
