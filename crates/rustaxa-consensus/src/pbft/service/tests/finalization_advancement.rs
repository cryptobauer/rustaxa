//! Checks native finalization action validation and publication.

use super::*;

#[test]
fn finalization_advancement_error_clears_application_root_state() {
    use crate::pbft::finalization::{PbftFinalizationCleanupIntent, PbftFinalizationRuntimeAction};

    let (path, storage) = temp_storage("rustaxa_consensus_pbft_service_finalization_error_cleanup");
    let service = PbftService::restore(storage, config(1)).unwrap();
    install_finalization_executor(
        &service,
        1,
        PbftFinalizationCleanupIntent {
            persist_pbft_block_metadata: false,
            reset_reward_votes: true,
            set_dag_block_order: false,
            update_sortition_params: false,
            update_finalized_transactions_status: false,
            update_pbft_chain: false,
            clear_anchor_dag_cache: false,
            finalize_final_chain: false,
            maybe_update_dynamic_lambda: false,
            advance_period: false,
            process_pillar_block: false,
        },
        vec![PbftFinalizationRuntimeAction::CommitRewardVotesResetRuntime],
    );

    let error = service
        .advance_finalization_reward_votes_reset(0)
        .expect_err("missing reset generation must reject cursor publication");
    assert!(
        error
            .to_string()
            .contains("PBFT_FINALIZE_POST_STORAGE_REWARD_VOTES_INVARIANT")
    );
    let manager = service.manager_state();
    assert!(manager.finalization_runtime_session.is_none());
    assert!(manager.finalization_runtime_plan.is_none());
    assert!(manager.finalization_sortition_commit_request.is_none());
    assert_eq!(manager.finalization_reward_votes_reset_generation, 0);
    drop(manager);

    drop(service);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalization_period_action_publishes_checked_successor_before_ack() -> Result<()> {
    use crate::pbft::finalization::{PbftFinalizationCleanupIntent, PbftFinalizationRuntimeAction};

    let (path, storage) =
        temp_storage("rustaxa_consensus_pbft_service_finalization_period_advance");
    let service = PbftService::restore(storage, config(1))?;
    install_finalization_executor(
        &service,
        1,
        PbftFinalizationCleanupIntent {
            persist_pbft_block_metadata: false,
            reset_reward_votes: false,
            set_dag_block_order: false,
            update_sortition_params: false,
            update_finalized_transactions_status: false,
            update_pbft_chain: false,
            clear_anchor_dag_cache: false,
            finalize_final_chain: false,
            maybe_update_dynamic_lambda: false,
            advance_period: true,
            process_pillar_block: false,
        },
        vec![PbftFinalizationRuntimeAction::AdvancePeriod],
    );

    let boundary = service.advance_period_after_finalization(0, 1)?;
    assert_eq!(boundary.snapshot.period, 2);
    assert!(boundary.next_step.complete);
    assert_eq!(service.manager_snapshot().period, 2);

    drop(service);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn finalization_dag_advancement_rejects_wrong_action_before_mutation() {
    use crate::pbft::finalization::{PbftFinalizationCleanupIntent, PbftFinalizationRuntimeAction};

    let (path, storage) =
        temp_storage("rustaxa_consensus_pbft_service_finalization_dag_wrong_action");
    let service = PbftService::restore(storage.clone(), config(1)).unwrap();
    let dag = dag_service(storage);
    let initial_period = dag.lock_dag().unwrap().state.period();
    install_finalization_executor(
        &service,
        1,
        PbftFinalizationCleanupIntent {
            persist_pbft_block_metadata: false,
            reset_reward_votes: false,
            set_dag_block_order: false,
            update_sortition_params: false,
            update_finalized_transactions_status: false,
            update_pbft_chain: false,
            clear_anchor_dag_cache: false,
            finalize_final_chain: true,
            maybe_update_dynamic_lambda: false,
            advance_period: false,
            process_pillar_block: false,
        },
        vec![PbftFinalizationRuntimeAction::FinalizeFinalChain],
    );

    let boundary = service
        .advance_finalization_dag_order(&dag, 0)
        .expect("wrong action returns a terminal boundary");
    assert!(!boundary.refresh_dag_counters);
    assert!(boundary.expired_dag_hashes.is_empty());
    assert_eq!(dag.lock_dag().unwrap().state.period(), initial_period);
    assert!(
        service
            .manager_state()
            .finalization_runtime_session
            .is_none()
    );

    drop(service);
    drop(dag);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalization_dag_operational_error_clears_application_root_state() {
    use crate::pbft::finalization::{PbftFinalizationCleanupIntent, PbftFinalizationRuntimeAction};

    let (path, storage) = temp_storage("rustaxa_consensus_pbft_service_finalization_dag_error");
    let service = PbftService::restore(storage.clone(), config(1)).unwrap();
    let dag = dag_service(storage);
    install_finalization_executor(
        &service,
        1,
        PbftFinalizationCleanupIntent {
            persist_pbft_block_metadata: false,
            reset_reward_votes: false,
            set_dag_block_order: true,
            update_sortition_params: false,
            update_finalized_transactions_status: false,
            update_pbft_chain: false,
            clear_anchor_dag_cache: false,
            finalize_final_chain: false,
            maybe_update_dynamic_lambda: false,
            advance_period: false,
            process_pillar_block: false,
        },
        vec![PbftFinalizationRuntimeAction::SetDagBlockOrder],
    );

    let error = service
        .advance_finalization_dag_order(&dag, 0)
        .expect_err("missing retained anchor must reject native DAG application");
    assert!(
        error
            .to_string()
            .contains("DAG_RUNTIME_FINALIZATION_ANCHOR_BLOCK")
    );
    let manager = service.manager_state();
    assert!(manager.finalization_runtime_session.is_none());
    assert!(manager.finalization_runtime_plan.is_none());
    drop(manager);

    drop(service);
    drop(dag);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalization_period_and_pillar_advancement_share_native_boundary() {
    use crate::pbft::finalization::{
        PbftFinalizationCleanupIntent, PbftFinalizationRuntimeAction, PbftFinalizationRuntimeStatus,
    };

    let (path, storage) = temp_storage("rustaxa_consensus_pbft_service_finalization_period_pillar");
    let service = PbftService::restore(storage, config(1)).unwrap();
    service.manager_state().state.set_period_for_test(3);
    install_finalization_executor(
        &service,
        2,
        PbftFinalizationCleanupIntent {
            persist_pbft_block_metadata: false,
            reset_reward_votes: false,
            set_dag_block_order: false,
            update_sortition_params: false,
            update_finalized_transactions_status: false,
            update_pbft_chain: false,
            clear_anchor_dag_cache: false,
            finalize_final_chain: false,
            maybe_update_dynamic_lambda: false,
            advance_period: true,
            process_pillar_block: true,
        },
        vec![
            PbftFinalizationRuntimeAction::AdvancePeriod,
            PbftFinalizationRuntimeAction::ProcessPillarBlock,
        ],
    );

    let period = service
        .advance_finalization_advance_period(0)
        .expect("period advancement reaches pillar leaf");
    assert_eq!(
        period.next_step.action,
        Some(PbftFinalizationRuntimeAction::ProcessPillarBlock)
    );
    assert_eq!(period.snapshot.period, 3);
    assert!(
        service
            .manager_state()
            .finalization_runtime_session
            .is_some()
    );

    let pillar = service
        .advance_finalization_pillar_post_processing(1, 1)
        .expect("pillar acknowledgement completes finalization");
    assert_eq!(
        pillar.next_step.runtime_status,
        PbftFinalizationRuntimeStatus::Complete
    );
    assert!(pillar.next_step.complete);
    assert!(
        service
            .manager_state()
            .finalization_runtime_session
            .is_none()
    );

    drop(service);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn final_chain_advancement_derives_retained_blocks_per_year() {
    use crate::pbft::finalization::{
        PbftFinalizationCleanupIntent, PbftFinalizationRuntimeAction, PbftFinalizationRuntimeStatus,
    };

    let (path, storage) = temp_storage("rustaxa_consensus_pbft_service_finalization_final_chain");
    let service = PbftService::restore(storage, config(1)).unwrap();
    install_finalization_executor(
        &service,
        2,
        PbftFinalizationCleanupIntent {
            persist_pbft_block_metadata: false,
            reset_reward_votes: false,
            set_dag_block_order: false,
            update_sortition_params: false,
            update_finalized_transactions_status: false,
            update_pbft_chain: false,
            clear_anchor_dag_cache: false,
            finalize_final_chain: true,
            maybe_update_dynamic_lambda: false,
            advance_period: false,
            process_pillar_block: false,
        },
        vec![PbftFinalizationRuntimeAction::FinalizeFinalChain],
    );

    let boundary = service
        .advance_finalization_final_chain_dispatch(0, 2)
        .expect("retained blocks-per-year validates FinalChain dispatch");
    assert_eq!(
        boundary.next_step.runtime_status,
        PbftFinalizationRuntimeStatus::Complete
    );
    assert!(boundary.next_step.complete);
    assert!(
        service
            .manager_state()
            .finalization_runtime_session
            .is_none()
    );

    drop(service);
    let _ = std::fs::remove_dir_all(path);
}
