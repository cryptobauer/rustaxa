//! Checks the intent, committed state facts, and publication decision.

use super::*;

#[test]
fn external_evm_state_commit_intent_must_match_rust_plan() {
    let (mut session, commit_plan, publication_plan) = external_evm_state_commit_session();
    let step = final_chain_execution_session_next(&mut session);
    assert_eq!(
        step.action,
        FINAL_CHAIN_EXECUTION_ACTION_REQUEST_EXTERNAL_EVM_STATE_COMMIT
    );
    let mut request = state_commit_request(&commit_plan, &publication_plan);
    request.plan_id[0] ^= 0xff;

    let intent =
        final_chain_execution_session_request_external_evm_state_commit(&mut session, request);

    assert_eq!(intent.status, FINAL_CHAIN_EVM_STATE_COMMIT_INTENT_REJECTED);
    assert_eq!(
        intent.error_code,
        "FINAL_CHAIN_EVM_STATE_COMMIT_PLAN_ID_MISMATCH"
    );
    assert_eq!(session.status, FINAL_CHAIN_EXECUTION_STATUS_REJECTED);
}

#[test]
fn external_evm_lifecycle_requires_ready_state_commit_intent() {
    let (mut session, commit_plan, publication_plan) = external_evm_state_commit_session();

    let decision = final_chain_execution_session_report_external_evm_lifecycle(
        &mut session,
        lifecycle_report(
            &commit_plan,
            &publication_plan,
            FINAL_CHAIN_EVM_LIFECYCLE_STATUS_COMMITTED,
            String::new(),
        ),
    );

    assert_eq!(decision.status, FINAL_CHAIN_EVM_COMMIT_DECISION_REJECTED);
    assert_eq!(decision.error_code, "FINAL_CHAIN_EVM_LIFECYCLE_UNEXPECTED");
    assert_eq!(session.status, FINAL_CHAIN_EXECUTION_STATUS_REJECTED);
}

#[test]
fn external_evm_committed_lifecycle_after_intent_can_publish() {
    let (mut session, commit_plan, publication_plan) = external_evm_state_commit_session();

    let intent = final_chain_execution_session_request_external_evm_state_commit(
        &mut session,
        state_commit_request(&commit_plan, &publication_plan),
    );
    assert_eq!(
        intent.status,
        FINAL_CHAIN_EVM_STATE_COMMIT_INTENT_READY_TO_COMMIT
    );
    assert_eq!(
        session.status,
        FINAL_CHAIN_EXECUTION_STATUS_WAITING_EXTERNAL_EVM_STATE_COMMIT
    );
    let step = final_chain_execution_session_next(&mut session);
    assert_eq!(
        step.action,
        FINAL_CHAIN_EXECUTION_ACTION_REPORT_EXTERNAL_EVM_LIFECYCLE
    );

    let decision = final_chain_execution_session_report_external_evm_lifecycle(
        &mut session,
        lifecycle_report(
            &commit_plan,
            &publication_plan,
            FINAL_CHAIN_EVM_LIFECYCLE_STATUS_COMMITTED,
            String::new(),
        ),
    );

    assert_eq!(
        decision.status,
        FINAL_CHAIN_EVM_COMMIT_DECISION_READY_TO_PUBLISH
    );
    assert_eq!(decision.request_id, publication_plan.request_id);
    assert_eq!(decision.plan_id, publication_plan.plan_id);
    assert_eq!(
        decision.decision_id,
        final_chain_external_evm_commit_decision_id(
            publication_plan.request_id,
            publication_plan.plan_id,
            publication_plan.period,
            publication_plan.block_hash,
        )
    );
    assert_eq!(decision.publication_block_hash, publication_plan.block_hash);
    assert!(decision.error_code.is_empty());
    assert_eq!(
        session.status,
        FINAL_CHAIN_EXECUTION_STATUS_WAITING_EXTERNAL_EVM_STORAGE_PUBLICATION
    );
    let step = final_chain_execution_session_next(&mut session);
    assert_eq!(
        step.action,
        FINAL_CHAIN_EXECUTION_ACTION_PUBLISH_EXTERNAL_EVM_STORAGE
    );
    assert_eq!(
        step.status,
        FINAL_CHAIN_EXECUTION_STATUS_WAITING_EXTERNAL_EVM_STORAGE_PUBLICATION
    );
    assert!(step.error_code.is_empty());
}

#[test]
fn external_evm_non_committed_lifecycle_after_intent_cannot_publish() {
    for (status, expected) in [
        (
            FINAL_CHAIN_EVM_LIFECYCLE_STATUS_DISCARDED,
            "FINAL_CHAIN_EVM_LIFECYCLE_DISCARDED",
        ),
        (
            FINAL_CHAIN_EVM_LIFECYCLE_STATUS_REJECTED,
            "FINAL_CHAIN_EVM_LIFECYCLE_REJECTED",
        ),
    ] {
        let (mut session, commit_plan, publication_plan) = external_evm_state_commit_session();
        let intent = final_chain_execution_session_request_external_evm_state_commit(
            &mut session,
            state_commit_request(&commit_plan, &publication_plan),
        );
        assert_eq!(
            intent.status,
            FINAL_CHAIN_EVM_STATE_COMMIT_INTENT_READY_TO_COMMIT
        );

        let decision = final_chain_execution_session_report_external_evm_lifecycle(
            &mut session,
            lifecycle_report(&commit_plan, &publication_plan, status, String::new()),
        );

        assert_eq!(decision.status, FINAL_CHAIN_EVM_COMMIT_DECISION_REJECTED);
        assert_eq!(decision.error_code, expected);
        let step = final_chain_execution_session_next(&mut session);
        assert_eq!(step.action, FINAL_CHAIN_EXECUTION_ACTION_REJECT);
        assert_eq!(step.status, FINAL_CHAIN_EXECUTION_STATUS_REJECTED);
    }
}

#[test]
fn external_evm_failed_lifecycle_preserves_executor_error() {
    let (mut session, commit_plan, publication_plan) = external_evm_state_commit_session();
    let intent = final_chain_execution_session_request_external_evm_state_commit(
        &mut session,
        state_commit_request(&commit_plan, &publication_plan),
    );
    assert_eq!(
        intent.status,
        FINAL_CHAIN_EVM_STATE_COMMIT_INTENT_READY_TO_COMMIT
    );

    let decision = final_chain_execution_session_report_external_evm_lifecycle(
        &mut session,
        lifecycle_report(
            &commit_plan,
            &publication_plan,
            FINAL_CHAIN_EVM_LIFECYCLE_STATUS_REJECTED,
            "STATE_API_COMMIT_FAILED: boom".to_string(),
        ),
    );

    assert_eq!(decision.status, FINAL_CHAIN_EVM_COMMIT_DECISION_REJECTED);
    assert_eq!(
        decision.error_code,
        "FINAL_CHAIN_EVM_LIFECYCLE_REJECTED: STATE_API_COMMIT_FAILED: boom"
    );
    assert_eq!(session.status, FINAL_CHAIN_EXECUTION_STATUS_REJECTED);
}

#[test]
fn external_evm_lifecycle_after_intent_must_keep_commit_facts() {
    let (mut session, commit_plan, publication_plan) = external_evm_state_commit_session();
    let intent = final_chain_execution_session_request_external_evm_state_commit(
        &mut session,
        state_commit_request(&commit_plan, &publication_plan),
    );
    assert_eq!(
        intent.status,
        FINAL_CHAIN_EVM_STATE_COMMIT_INTENT_READY_TO_COMMIT
    );
    let mut report = lifecycle_report(
        &commit_plan,
        &publication_plan,
        FINAL_CHAIN_EVM_LIFECYCLE_STATUS_COMMITTED,
        String::new(),
    );
    report.post_rewards_state_root[0] ^= 0xff;

    let decision =
        final_chain_execution_session_report_external_evm_lifecycle(&mut session, report);

    assert_eq!(decision.status, FINAL_CHAIN_EVM_COMMIT_DECISION_REJECTED);
    assert_eq!(
        decision.error_code,
        "FINAL_CHAIN_EVM_LIFECYCLE_POST_REWARDS_ROOT_MISMATCH"
    );
    assert_eq!(session.status, FINAL_CHAIN_EXECUTION_STATUS_REJECTED);
}

#[test]
fn external_evm_lifecycle_rejects_wrong_committed_descriptor() {
    let (mut session, commit_plan, publication_plan) = external_evm_state_commit_session();
    let intent = final_chain_execution_session_request_external_evm_state_commit(
        &mut session,
        state_commit_request(&commit_plan, &publication_plan),
    );
    assert_eq!(
        intent.status,
        FINAL_CHAIN_EVM_STATE_COMMIT_INTENT_READY_TO_COMMIT
    );
    let mut report = lifecycle_report(
        &commit_plan,
        &publication_plan,
        FINAL_CHAIN_EVM_LIFECYCLE_STATUS_COMMITTED,
        String::new(),
    );
    report.committed_state.as_mut().unwrap().state_root[0] ^= 0xff;

    let decision =
        final_chain_execution_session_report_external_evm_lifecycle(&mut session, report);

    assert_eq!(decision.status, FINAL_CHAIN_EVM_COMMIT_DECISION_REJECTED);
    assert_eq!(
        decision.error_code,
        "FINAL_CHAIN_EVM_LIFECYCLE_COMMITTED_DESCRIPTOR_MISMATCH"
    );
}

#[test]
fn commit_result_descriptor_is_checked_before_ambiguous_commit_classification() {
    let (mut session, commit_plan, publication_plan) = external_evm_state_commit_session();
    let intent = final_chain_execution_session_request_external_evm_state_commit(
        &mut session,
        state_commit_request(&commit_plan, &publication_plan),
    );
    let result = FinalChainExternalEvmStateCommitResult {
        request_id: intent.request_id,
        state_api_epoch: intent.state_api_epoch,
        plan_id: intent.plan_id,
        period: intent.period,
        publication_block_hash: intent.publication_block_hash,
        prior_state: intent.prior_state,
        post_transaction_state_root: intent.post_transaction_state_root,
        post_rewards_state_root: intent.post_rewards_state_root,
        concrete_marker_rlp: intent.concrete_marker_rlp.clone(),
        concrete_projection_rlp: intent.concrete_projection_rlp.clone(),
        concrete_projection_hash: intent.concrete_projection_hash,
        concrete_provenance_rlp: intent.concrete_provenance_rlp.clone(),
        committed_state: Some(FinalChainExternalEvmCommittedStateDescriptor {
            period: intent.period,
            state_root: intent.post_rewards_state_root,
        }),
        status: FINAL_CHAIN_EVM_LIFECYCLE_STATUS_COMMITTED,
        error_code: String::new(),
    };
    assert_eq!(
        validate_external_evm_state_commit_result_facts(&intent, &commit_plan, &result),
        Ok(())
    );
    let mut wrong_period = result.clone();
    wrong_period.committed_state.as_mut().unwrap().period = intent.prior_state.period;
    let mut wrong_root = result.clone();
    wrong_root.committed_state.as_mut().unwrap().state_root[0] ^= 1;
    let mut missing = result.clone();
    missing.committed_state = None;
    for invalid in [wrong_period, wrong_root, missing.clone()] {
        assert_eq!(
            validate_external_evm_state_commit_result_facts(&intent, &commit_plan, &invalid),
            Err("FINAL_CHAIN_STATE_COMMIT_DESCRIPTOR_MISMATCH")
        );
    }
    missing.status = FINAL_CHAIN_EVM_LIFECYCLE_STATUS_REJECTED;
    assert_eq!(
        validate_external_evm_state_commit_result_facts(&intent, &commit_plan, &missing),
        Ok(())
    );
}
