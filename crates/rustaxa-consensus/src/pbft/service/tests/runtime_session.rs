//! Checks native runtime and proposal session cursor ownership.

use super::*;

#[test]
fn owned_runtime_cursor_preserves_same_tick_replacement_and_committed_delay() {
    use crate::pbft::manager::{
        PbftManagerRuntimeActionReport, PbftManagerRuntimeActionResultCode,
    };
    let (path, storage) = temp_storage("rustaxa_owned_runtime_cursor");
    let service = PbftService::restore(storage, config(1)).unwrap();
    service.complete_bootstrap();
    service.transition_to_filter().unwrap();
    service.transition_to_certify().unwrap();
    let before = service.manager_snapshot().next_step_time_ms;
    let delay = service.delay_certify_poll().unwrap();
    assert_eq!(delay.status, PbftLifecycleActionStatus::Applied);
    let snapshot = service.manager_snapshot();
    assert!(snapshot.next_step_time_ms > before);
    let fact = PbftManagerRuntimeTickFact {
        tick_id: 7,
        state: snapshot.state,
        period: snapshot.period,
        round: snapshot.round,
        step: snapshot.step,
        network_available: false,
        network_pbft_syncing: false,
        has_eligible_wallet: false,
        polling_interval_ms: 100,
    };
    let old = service.begin_owned_runtime_session(fact).unwrap();
    let step = service.owned_runtime_session_next(&old).unwrap();
    let replacement = service.begin_owned_runtime_session(fact).unwrap();
    assert!(!service.discard_owned_runtime_session(&old));
    assert!(service.owned_runtime_session_next(&old).is_err());
    assert!(
        service
            .report_owned_runtime_session(
                &old,
                PbftManagerRuntimeActionReport {
                    cursor: step.cursor,
                    action: step.action.unwrap(),
                    success: true,
                    result: PbftManagerRuntimeActionResultCode::StateActionDone,
                    go_finish_state: false,
                    loop_back_finish_state: false,
                    has_eligible_wallet: false,
                    has_new_round: false,
                    new_round: 0,
                    error_code: String::new(),
                }
            )
            .is_err()
    );
    assert_eq!(
        service.owned_runtime_session_next(&replacement).unwrap(),
        step
    );
    assert_eq!(
        service.manager_snapshot().next_step_time_ms,
        snapshot.next_step_time_ms
    );
    assert!(service.discard_owned_runtime_session(&replacement));
    assert_eq!(
        service.manager_snapshot().next_step_time_ms,
        snapshot.next_step_time_ms
    );
    let fresh = service
        .begin_owned_runtime_session(PbftManagerRuntimeTickFact { tick_id: 8, ..fact })
        .unwrap();
    assert_eq!(
        service.owned_runtime_session_next(&fresh).unwrap().tick_id,
        8
    );
    assert_eq!(
        service.manager_snapshot().next_step_time_ms,
        snapshot.next_step_time_ms
    );
    assert!(service.discard_owned_runtime_session(&fresh));
    drop(service);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn service_owns_manager_executor_session_cursors() {
    use crate::pbft::manager::{
        PbftManagerProposalInitialFact, PbftManagerRuntimeStateCode, PbftManagerRuntimeStatus,
        PbftManagerRuntimeTickFact, PbftManagerStateActionFact,
    };

    let (path, storage) = temp_storage("rustaxa_consensus_pbft_service_session_owner");
    let service = PbftService::restore(storage, config(1)).unwrap();
    let tick = PbftManagerRuntimeTickFact {
        tick_id: 42,
        state: PbftManagerRuntimeStateCode::Filter,
        period: 10,
        round: 2,
        step: 3,
        network_available: true,
        network_pbft_syncing: false,
        has_eligible_wallet: true,
        polling_interval_ms: 100,
    };
    let proposal = PbftManagerProposalInitialFact {
        period: 10,
        round: 2,
        previous_pbft_block_hash: H256::repeat_byte(1),
        last_period_dag_anchor_hash: H256::repeat_byte(2),
        dag_genesis_hash: H256::repeat_byte(2),
        dag_blocks_size: 10,
        ghost_path_move_back: 0,
        pbft_gas_limit: 100,
        extra_data_required: false,
        extra_data_available: false,
        final_chain_hash_valid: true,
        final_chain_hash: H256::repeat_byte(3),
        wallets: Vec::new(),
        ghost_path: Vec::new(),
        has_non_finalized_fallback: false,
        non_finalized_fallback_hash: H256::zero(),
    };

    service.begin_runtime_session(tick);
    service.begin_proposal_session(proposal.clone());
    service.begin_pbft_sync_queue_drain();
    assert!(service.runtime_session_next().is_none());
    assert!(service.proposal_session_next().is_none());
    assert!(service.pbft_sync_queue_drain_next().is_none());

    service.begin_state_action_effect_session(PbftManagerStateActionFact {
        state: PbftManagerRuntimeStateCode::Filter,
        period: 10,
        round: 2,
        step: 3,
        elapsed_round_ms: 250,
        elapsed_finish_poll_ms: 0,
        deadline_ms: 1_000,
        current_round_lambda_ms: 100,
        polling_interval_ms: 100,
        has_previous_round_next_null: false,
        has_previous_round_next_value: false,
        previous_round_next_value_hash: [0x11; 32],
        has_current_round_soft_value: false,
        current_round_soft_value_hash: [0x22; 32],
        has_cert_voted_block: false,
        cert_voted_block_hash: [0x33; 32],
        already_next_voted_value: false,
        already_next_voted_null: false,
    });
    assert!(service.state_action_effect_session_next().is_some());

    service.complete_bootstrap();
    service.begin_runtime_session(tick);
    assert!(service.runtime_session_next().is_some());
    service.abort_runtime_session();
    assert_eq!(
        service.runtime_session_next().unwrap().status,
        PbftManagerRuntimeStatus::ContractError
    );

    service.begin_proposal_session(proposal);
    assert!(service.proposal_session_next().is_some());
    service.begin_pbft_sync_queue_drain();
    assert!(service.pbft_sync_queue_drain_next().is_some());

    drop(service);
    let _ = std::fs::remove_dir_all(path);
}
