//! Accepts external lifecycle and state commit results and decides publication readiness.

use super::*;

/// External EVM staged-state lifecycle report.
///
/// The external executor owns `StateAPI`, `state_db/`, staged commit/discard,
/// and any reward-state mutation. Rust validates only stable identity and
/// descriptor facts: request id, period, prior root, post-transaction root,
/// post-rewards root, observed committed descriptor, publication block hash,
/// lifecycle status, and error code. It never receives EVM handles or state
/// diffs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FinalChainExternalEvmLifecycleReport {
    pub request_id: [u8; 32],
    pub state_api_epoch: u64,
    pub plan_id: [u8; 32],
    pub period: FinalChainBlockNumber,
    pub prior_state: FinalChainExternalEvmCommittedStateDescriptor,
    pub post_transaction_state_root: [u8; 32],
    pub post_rewards_state_root: [u8; 32],
    pub publication_block_hash: [u8; 32],
    pub committed_state: Option<FinalChainExternalEvmCommittedStateDescriptor>,
    pub status: u8,
    pub error_code: String,
}

/// Final Rust decision after external EVM lifecycle validation.
///
/// A ready decision proves Rust consensus has validated every deterministic
/// fact needed for external-EVM FinalChain publication after the executor
/// reports committed staged state. `decision_id` is derived by Rust from the
/// accepted post-commit lifecycle facts; the publication API rejects zero or
/// mismatched ids so a state-commit intent cannot be accidentally reused as a
/// publish decision. The function returning this type still does not write
/// storage; storage publication remains an explicit follow-up boundary.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FinalChainExternalEvmCommitDecision {
    pub request_id: [u8; 32],
    pub plan_id: [u8; 32],
    pub decision_id: [u8; 32],
    pub period: FinalChainBlockNumber,
    pub publication_block_hash: [u8; 32],
    pub status: u8,
    pub error_code: String,
}

/// Validates external EVM staged-state lifecycle facts and returns the final
/// Rust commit decision.
///
/// A committed lifecycle report must follow a ready state-commit intent and
/// match the exact EVM execution root, post-rewards root, and publication block
/// hash derived by Rust. Ready publication decisions remain non-mutating and
/// advance the session to an explicit storage-publication action; callers must
/// still drive that action before FinalChain storage is written.
pub fn final_chain_execution_session_report_external_evm_lifecycle(
    session: &mut FinalChainExecutionSession,
    report: FinalChainExternalEvmLifecycleReport,
) -> FinalChainExternalEvmCommitDecision {
    if session.status != FINAL_CHAIN_EXECUTION_STATUS_WAITING_EXTERNAL_EVM_STATE_COMMIT {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = "FINAL_CHAIN_EVM_LIFECYCLE_UNEXPECTED".to_string();
        return rejected_external_evm_commit_decision(
            session.block_number,
            &session.metadata,
            session.error_code.clone(),
        );
    }
    let Some(intent) = session.external_evm_state_commit_intent.as_ref() else {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = "FINAL_CHAIN_EVM_LIFECYCLE_WITHOUT_STATE_COMMIT_INTENT".to_string();
        return rejected_external_evm_commit_decision(
            session.block_number,
            &session.metadata,
            session.error_code.clone(),
        );
    };
    if report.request_id != intent.request_id {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = "FINAL_CHAIN_EVM_LIFECYCLE_INTENT_REQUEST_ID_MISMATCH".to_string();
        return rejected_external_evm_commit_decision(
            session.block_number,
            &session.metadata,
            session.error_code.clone(),
        );
    }
    if report.state_api_epoch != intent.state_api_epoch {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = "FINAL_CHAIN_EVM_LIFECYCLE_STATE_API_EPOCH_MISMATCH".to_string();
        return rejected_external_evm_commit_decision(
            session.block_number,
            &session.metadata,
            session.error_code.clone(),
        );
    }
    if report.plan_id != intent.plan_id {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = "FINAL_CHAIN_EVM_LIFECYCLE_INTENT_PLAN_ID_MISMATCH".to_string();
        return rejected_external_evm_commit_decision(
            session.block_number,
            &session.metadata,
            session.error_code.clone(),
        );
    }
    if report.period != intent.period {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = "FINAL_CHAIN_EVM_LIFECYCLE_INTENT_PERIOD_MISMATCH".to_string();
        return rejected_external_evm_commit_decision(
            session.block_number,
            &session.metadata,
            session.error_code.clone(),
        );
    }
    if report.publication_block_hash != intent.publication_block_hash {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = "FINAL_CHAIN_EVM_LIFECYCLE_INTENT_BLOCK_HASH_MISMATCH".to_string();
        return rejected_external_evm_commit_decision(
            session.block_number,
            &session.metadata,
            session.error_code.clone(),
        );
    }
    let report_facts = FinalChainExternalEvmStateCommitRequest {
        request_id: report.request_id,
        state_api_epoch: report.state_api_epoch,
        plan_id: report.plan_id,
        period: report.period,
        prior_state: report.prior_state,
        post_transaction_state_root: report.post_transaction_state_root,
        post_rewards_state_root: report.post_rewards_state_root,
        publication_block_hash: report.publication_block_hash,
        concrete_marker_rlp: intent.concrete_marker_rlp.clone(),
        concrete_projection_rlp: intent.concrete_projection_rlp.clone(),
        concrete_projection_hash: intent.concrete_projection_hash,
        concrete_provenance_rlp: intent.concrete_provenance_rlp.clone(),
    };
    if let Err(error_code) = validate_external_evm_state_commit_facts(
        session,
        &report_facts,
        "FINAL_CHAIN_EVM_LIFECYCLE",
    ) {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = error_code;
        return rejected_external_evm_commit_decision(
            session.block_number,
            &session.metadata,
            session.error_code.clone(),
        );
    }
    let expected_committed_state = FinalChainExternalEvmCommittedStateDescriptor {
        period: intent.period,
        state_root: intent.post_rewards_state_root,
    };
    match report.status {
        FINAL_CHAIN_EVM_LIFECYCLE_STATUS_COMMITTED
            if report.committed_state != Some(expected_committed_state) =>
        {
            session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
            session.error_code = "FINAL_CHAIN_EVM_LIFECYCLE_COMMITTED_DESCRIPTOR_MISMATCH".into();
            return rejected_external_evm_commit_decision(
                session.block_number,
                &session.metadata,
                session.error_code.clone(),
            );
        }
        FINAL_CHAIN_EVM_LIFECYCLE_STATUS_DISCARDED
            if report.committed_state != Some(intent.prior_state) =>
        {
            session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
            session.error_code = "FINAL_CHAIN_EVM_LIFECYCLE_DISCARDED_DESCRIPTOR_MISMATCH".into();
            return rejected_external_evm_commit_decision(
                session.block_number,
                &session.metadata,
                session.error_code.clone(),
            );
        }
        _ => {}
    }
    let has_error = !report.error_code.is_empty();
    if report.status == FINAL_CHAIN_EVM_LIFECYCLE_STATUS_COMMITTED && has_error {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = "FINAL_CHAIN_EVM_LIFECYCLE_COMMITTED_WITH_ERROR".to_string();
        return rejected_external_evm_commit_decision(
            session.block_number,
            &session.metadata,
            session.error_code.clone(),
        );
    }
    if report.status != FINAL_CHAIN_EVM_LIFECYCLE_STATUS_COMMITTED {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = match (report.status, report.error_code.is_empty()) {
            (FINAL_CHAIN_EVM_LIFECYCLE_STATUS_DISCARDED, true) => {
                "FINAL_CHAIN_EVM_LIFECYCLE_DISCARDED".to_string()
            }
            (FINAL_CHAIN_EVM_LIFECYCLE_STATUS_DISCARDED, false) => {
                format!("FINAL_CHAIN_EVM_LIFECYCLE_DISCARDED: {}", report.error_code)
            }
            (FINAL_CHAIN_EVM_LIFECYCLE_STATUS_REJECTED, true) => {
                "FINAL_CHAIN_EVM_LIFECYCLE_REJECTED".to_string()
            }
            (FINAL_CHAIN_EVM_LIFECYCLE_STATUS_REJECTED, false) => {
                format!("FINAL_CHAIN_EVM_LIFECYCLE_REJECTED: {}", report.error_code)
            }
            (_, true) => "FINAL_CHAIN_EVM_LIFECYCLE_STATUS_INVALID".to_string(),
            (_, false) => format!(
                "FINAL_CHAIN_EVM_LIFECYCLE_STATUS_INVALID: {}",
                report.error_code
            ),
        };
        return rejected_external_evm_commit_decision(
            session.block_number,
            &session.metadata,
            session.error_code.clone(),
        );
    }

    let decision = FinalChainExternalEvmCommitDecision {
        request_id: intent.request_id,
        plan_id: intent.plan_id,
        decision_id: final_chain_external_evm_commit_decision_id(
            intent.request_id,
            intent.plan_id,
            intent.period,
            intent.publication_block_hash,
        ),
        period: intent.period,
        publication_block_hash: intent.publication_block_hash,
        status: FINAL_CHAIN_EVM_COMMIT_DECISION_READY_TO_PUBLISH,
        error_code: String::new(),
    };
    session.external_evm_commit_decision = Some(decision.clone());
    session.status = FINAL_CHAIN_EXECUTION_STATUS_WAITING_EXTERNAL_EVM_STORAGE_PUBLICATION;
    session.error_code.clear();
    decision
}

/// Reports the external EVM state-commit result through a Rust-owned lifecycle
/// adapter.
///
/// The caller echoes the accepted identity/transition facts and supplies the
/// observed committed descriptor. Rust compares them with the session-owned
/// intent and commit plan, then advances only an exactly committed outcome to
/// publication. Discarded or rejected outcomes keep the marker durable so
/// restart recovery can require explicit StateAPI reconstruction evidence.
pub fn final_chain_execution_session_report_external_evm_state_commit_result(
    session: &mut FinalChainExecutionSession,
    result: FinalChainExternalEvmStateCommitResult,
) -> Result<FinalChainExternalEvmCommitDecision, anyhow::Error> {
    if session.status != FINAL_CHAIN_EXECUTION_STATUS_WAITING_EXTERNAL_EVM_STATE_COMMIT {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = "FINAL_CHAIN_EVM_STATE_COMMIT_RESULT_UNEXPECTED".to_string();
        return Ok(rejected_external_evm_commit_decision(
            session.block_number,
            &session.metadata,
            session.error_code.clone(),
        ));
    }
    let Some(intent) = session.external_evm_state_commit_intent.clone() else {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code =
            "FINAL_CHAIN_EVM_STATE_COMMIT_RESULT_WITHOUT_STATE_COMMIT_INTENT".to_string();
        return Ok(rejected_external_evm_commit_decision(
            session.block_number,
            &session.metadata,
            session.error_code.clone(),
        ));
    };
    let Some(commit_plan) = session.external_evm_commit_plan.as_ref() else {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = "FINAL_CHAIN_EVM_STATE_COMMIT_RESULT_WITHOUT_COMMIT_PLAN".to_string();
        return Ok(rejected_external_evm_commit_decision(
            session.block_number,
            &session.metadata,
            session.error_code.clone(),
        ));
    };

    let status = result.status;
    let validation = validate_external_evm_state_commit_result_facts(&intent, commit_plan, &result);
    if let Err(error_code) = validation {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = error_code.to_string();
        return Ok(rejected_external_evm_commit_decision(
            session.block_number,
            &session.metadata,
            session.error_code.clone(),
        ));
    }
    let decision = final_chain_execution_session_report_external_evm_lifecycle(
        session,
        FinalChainExternalEvmLifecycleReport {
            request_id: result.request_id,
            state_api_epoch: result.state_api_epoch,
            plan_id: result.plan_id,
            period: result.period,
            prior_state: result.prior_state,
            post_transaction_state_root: result.post_transaction_state_root,
            post_rewards_state_root: result.post_rewards_state_root,
            publication_block_hash: result.publication_block_hash,
            committed_state: result.committed_state,
            status,
            error_code: result.error_code,
        },
    );
    Ok(decision)
}

fn rejected_external_evm_commit_decision(
    block_number: FinalChainBlockNumber,
    _metadata: &rustaxa_types::PbftBlockMetadata,
    error_code: String,
) -> FinalChainExternalEvmCommitDecision {
    FinalChainExternalEvmCommitDecision {
        period: block_number,
        status: FINAL_CHAIN_EVM_COMMIT_DECISION_REJECTED,
        error_code,
        ..Default::default()
    }
}
