//! Checks reward reset metadata and provenance.

use super::*;

#[test]
fn finalization_reward_votes_reset_advances_with_matching_generation() {
    let (path, manager, dag) = finalization_sortition_services("pbft_manager_reward_reset_advance");
    let write_set = finalization_sortition_write_set(
        1,
        false,
        finalization_period_data(H256::repeat_byte(4), 0, &[]),
    );
    let mut runtime = manager.lock();
    install_reward_votes_reset_runtime(&mut runtime, write_set);
    let generation = commit_reward_votes_reset_generation(&runtime);
    runtime.finalization_reward_votes_reset_generation = generation;
    let verified_votes = reward_vote_cursor_commit_stub(
        crate::pbft_vote_runtime::RewardVoteCursor {
            period: 0,
            round: 0,
            step: 0,
            block_hash: H256::zero(),
        },
        generation,
    );

    let step = runtime
        .advance_finalization_reward_votes_reset(&verified_votes, 0)
        .expect("matching reset report advances");

    assert_eq!(step.runtime_status, PbftFinalizationRuntimeStatus::Active);
    assert_eq!(
        step.action,
        Some(PbftFinalizationRuntimeAction::SetDagBlockOrder)
    );
    drop(runtime);
    drop(manager);
    drop(dag);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalization_reward_votes_reset_rejects_invalid_provenance() {
    let (path, manager, dag) =
        finalization_sortition_services("pbft_manager_reward_reset_provenance");
    let write_set = finalization_sortition_write_set(
        1,
        false,
        finalization_period_data(H256::repeat_byte(4), 0, &[]),
    );
    let mut runtime = manager.lock();
    install_reward_votes_reset_runtime(&mut runtime, write_set);
    let generation = commit_reward_votes_reset_generation(&runtime);
    runtime.finalization_reward_votes_reset_generation = generation;
    let verified_votes = reward_vote_cursor_commit_stub(
        crate::pbft_vote_runtime::RewardVoteCursor {
            period: 0,
            round: 0,
            step: 0,
            block_hash: H256::zero(),
        },
        generation.wrapping_add(1),
    );

    let step = runtime
        .advance_finalization_reward_votes_reset(&verified_votes, 0)
        .expect("invalid provenance returns failed step");

    assert_eq!(
        step.runtime_status,
        PbftFinalizationRuntimeStatus::ActionFailed
    );
    assert_eq!(
        step.error_code,
        "PBFT_FINALIZE_LIVE_MUTATION_REWARD_VOTES_RESET_PROVENANCE_MISMATCH"
    );
    drop(runtime);
    drop(manager);
    drop(dag);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalization_reward_votes_reset_rejects_wrong_action_before_publication() {
    let (path, manager, dag) =
        finalization_sortition_services("pbft_manager_reward_reset_wrong_action");
    let write_set = finalization_sortition_write_set(
        1,
        false,
        finalization_period_data(H256::repeat_byte(4), 0, &[]),
    );
    let mut runtime = manager.lock();
    install_reward_votes_reset_runtime(&mut runtime, write_set);
    runtime
        .finalization_runtime_session
        .as_mut()
        .expect("reward runtime installed")
        .actions[0] = PbftFinalizationRuntimeAction::SetDagBlockOrder;
    let verified_votes = reward_vote_cursor_commit_stub(
        crate::pbft_vote_runtime::RewardVoteCursor {
            period: 0,
            round: 0,
            step: 0,
            block_hash: H256::zero(),
        },
        1,
    );

    let step = runtime
        .advance_finalization_reward_votes_reset(&verified_votes, 0)
        .expect("wrong action returns a terminal step");

    assert_eq!(
        step.runtime_status,
        PbftFinalizationRuntimeStatus::ActionFailed
    );
    assert_eq!(step.error_code, "PBFT_FINALIZE_RUNTIME_ACTION_MISMATCH");
    assert!(
        verified_votes
            .request
            .lock()
            .expect("request lock")
            .is_none()
    );
    drop(runtime);
    drop(manager);
    drop(dag);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalization_reward_votes_reset_rejects_metadata_mismatch() {
    let (path, manager, dag) =
        finalization_sortition_services("pbft_manager_reward_reset_metadata");
    let write_set = finalization_sortition_write_set(
        1,
        false,
        finalization_period_data(H256::repeat_byte(4), 0, &[]),
    );
    let mut runtime = manager.lock();
    install_reward_votes_reset_runtime(&mut runtime, write_set);
    let generation = commit_reward_votes_reset_generation(&runtime);
    runtime.finalization_reward_votes_reset_generation = generation;
    let verified_votes = reward_vote_cursor_commit_stub(
        crate::pbft_vote_runtime::RewardVoteCursor {
            period: 0,
            round: 0,
            step: 0,
            block_hash: H256::repeat_byte(9),
        },
        generation,
    );

    let step = runtime
        .advance_finalization_reward_votes_reset(&verified_votes, 0)
        .expect("metadata mismatch returns failed step");

    assert_eq!(
        step.runtime_status,
        PbftFinalizationRuntimeStatus::ActionFailed
    );
    assert_eq!(
        step.error_code,
        "PBFT_FINALIZE_LIVE_MUTATION_REWARD_VOTES_METADATA_MISMATCH"
    );
    drop(runtime);
    drop(manager);
    drop(dag);
    let _ = std::fs::remove_dir_all(path);
}
