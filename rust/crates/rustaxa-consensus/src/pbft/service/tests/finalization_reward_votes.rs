//! Checks fresh reward reset and identity failures.

use super::*;

#[test]
fn fresh_finalization_prepares_and_publishes_reward_votes_through_native_root() {
    use crate::pbft::finalization::PbftFinalizationRuntimeAction;

    let (path, storage) = temp_storage("rustaxa_consensus_pbft_service_reward_start");
    let service = PbftService::restore(storage.clone(), config(1)).unwrap();
    let dag = dag_service(storage.clone());
    let block_hash = H256::repeat_byte(0x61);
    let _ = seed_reward_cert_votes(&service, block_hash, 12);

    let boundary = service
        .start_finalization_executor(&dag, reward_finalization_start_request(block_hash))
        .expect("native reward stage prepares and persists");
    assert_eq!(
        boundary.next_step.action,
        Some(PbftFinalizationRuntimeAction::CommitRewardVotesResetRuntime)
    );
    assert!(storage.extra_reward_votes_reset_generation() > 0);
    let durable = storage
        .pbft()
        .finalized_reward_vote_cursor()
        .unwrap()
        .expect("reward cursor persisted with primary storage");
    assert_eq!(durable.period, 12);
    assert_eq!(durable.round, 2);
    assert_eq!(durable.step, 3);
    assert_eq!(durable.block_hash, block_hash);
    assert!(!durable.votes_bundle_rlp.is_empty());

    let completed = service
        .advance_finalization_reward_votes_reset(boundary.next_step.action_index)
        .expect("native reward cursor publishes");
    assert!(completed.next_step.complete);
    let snapshot = service
        .verified_votes()
        .reward_vote_cursor_snapshot()
        .unwrap();
    assert!(snapshot.found);
    assert_eq!(snapshot.period, 12);
    assert_eq!(snapshot.round, 2);
    assert_eq!(snapshot.step, 3);
    assert_eq!(snapshot.block_hash, block_hash);

    drop(service);
    drop(dag);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn fresh_finalization_reward_identity_failure_clears_stale_manager_state() {
    use crate::pbft::finalization::{PbftFinalizationCleanupIntent, PbftFinalizationRuntimeAction};

    let (path, storage) = temp_storage("rustaxa_consensus_pbft_service_reward_start_reject");
    let service = PbftService::restore(storage.clone(), config(1)).unwrap();
    let dag = dag_service(storage.clone());
    let _ = seed_reward_cert_votes(&service, H256::repeat_byte(0x61), 12);
    install_finalization_executor(
        &service,
        11,
        PbftFinalizationCleanupIntent {
            persist_pbft_block_metadata: false,
            reset_reward_votes: false,
            set_dag_block_order: false,
            update_sortition_params: false,
            update_finalized_transactions_status: false,
            update_pbft_chain: true,
            clear_anchor_dag_cache: false,
            finalize_final_chain: false,
            maybe_update_dynamic_lambda: false,
            advance_period: false,
            process_pillar_block: false,
        },
        vec![PbftFinalizationRuntimeAction::UpdatePbftChain],
    );
    {
        let mut manager = service.manager_state();
        manager.finalization_reward_votes_reset_generation = 99;
    }

    let error = service
        .start_finalization_executor(
            &dag,
            reward_finalization_start_request(H256::repeat_byte(0x62)),
        )
        .expect_err("mismatched reward identity rejects fresh start");
    assert!(
        error
            .to_string()
            .contains("PBFT_REWARD_VOTES_RESET_CERT_IDENTITY_MISMATCH")
    );
    assert_eq!(storage.extra_reward_votes_reset_generation(), 0);
    assert!(
        storage
            .pbft()
            .finalized_reward_vote_cursor()
            .unwrap()
            .is_none()
    );
    let manager = service.manager_state();
    assert!(manager.finalization_runtime_session.is_none());
    assert!(manager.finalization_runtime_plan.is_none());
    assert!(manager.finalization_sortition_commit_request.is_none());
    assert_eq!(manager.finalization_reward_votes_reset_generation, 0);
    drop(manager);

    drop(service);
    drop(dag);
    let _ = std::fs::remove_dir_all(path);
}
