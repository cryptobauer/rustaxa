//! Accepts execution results only for the bound ordered transaction request.

use super::*;

/// Binds the exact concrete prior descriptor into the execution request.
///
/// System-transaction planning is read-only and may happen before this call,
/// but no transaction execution may begin until the request is rebound. The
/// concrete descriptor is part of the deterministic request identity, which
/// prevents an otherwise identical period plan from being replayed on another
/// state root.
pub(super) fn final_chain_execution_session_bind_external_evm_prior_state(
    session: &mut FinalChainExecutionSession,
    prior_state: FinalChainExternalEvmCommittedStateDescriptor,
) -> Result<FinalChainEvmExecutionRequest, anyhow::Error> {
    ensure!(
        session.status == FINAL_CHAIN_EXECUTION_STATUS_WAITING_EXTERNAL_EVM,
        "FINAL_CHAIN_EVM_PRIOR_STATE_UNEXPECTED"
    );
    ensure!(
        prior_state.state_root != [0; 32],
        "FINAL_CHAIN_EVM_PRIOR_STATE_ROOT_MISSING"
    );
    let request = session
        .evm_request
        .as_mut()
        .ok_or_else(|| anyhow::anyhow!("FINAL_CHAIN_EVM_PRIOR_STATE_WITHOUT_REQUEST"))?;
    request.prior_state = prior_state;
    request.request_id = execution_request_id(
        session.block_number,
        &session.metadata,
        session.request.block_gas_limit,
        prior_state,
        &request.transactions,
    );
    Ok(request.clone())
}

/// Validates an external EVM report against the session's pending request.
///
/// A successful report advances the session to the rewards/state-root boundary
/// instead of committing storage. Failed reports stay terminal rejections.
pub fn final_chain_execution_session_report_evm(
    session: &mut FinalChainExecutionSession,
    report: FinalChainEvmExecutionReport,
) -> FinalChainExecutionStep {
    final_chain_execution_session_report_evm_inner(None, session, report)
}

/// Validates an EVM report and prepares the FinalChain-owned rewards plan used
/// by the production external-execution facade.
pub fn final_chain_execution_session_report_evm_with_final_chain(
    final_chain: &FinalChain,
    session: &mut FinalChainExecutionSession,
    report: FinalChainEvmExecutionReport,
) -> FinalChainExecutionStep {
    final_chain_execution_session_report_evm_inner(Some(final_chain), session, report)
}

fn final_chain_execution_session_report_evm_inner(
    final_chain: Option<&FinalChain>,
    session: &mut FinalChainExecutionSession,
    report: FinalChainEvmExecutionReport,
) -> FinalChainExecutionStep {
    let Some(request) = session.evm_request.as_ref() else {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = "FINAL_CHAIN_EVM_REPORT_WITHOUT_REQUEST".to_string();
        return final_chain_execution_session_next(session);
    };
    if request.request_id != report.request_id {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = "FINAL_CHAIN_EVM_REPORT_REQUEST_ID_MISMATCH".to_string();
        return final_chain_execution_session_next(session);
    }
    if report.state_api_epoch != request.state_api_epoch {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = "FINAL_CHAIN_EVM_REPORT_STATE_API_EPOCH_MISMATCH".to_string();
        return final_chain_execution_session_next(session);
    }
    if report.prior_state != request.prior_state {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = "FINAL_CHAIN_EVM_REPORT_PRIOR_STATE_MISMATCH".to_string();
        return final_chain_execution_session_next(session);
    }
    if report.concrete_marker_rlp != request.concrete_marker_rlp
        || report.concrete_plan_hash != request.concrete_plan_hash
        || report.transactions_hash != request.transactions_hash
        || report.rewards_hash != request.rewards_hash
    {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = "FINAL_CHAIN_EVM_REPORT_CONCRETE_IDENTITY_MISMATCH".to_string();
        return final_chain_execution_session_next(session);
    }
    if decode_concrete_execution_marker(&report.concrete_marker_rlp).is_err()
        || concrete_state_bytes_digest(&report.concrete_marker_rlp) == [0; 32]
    {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = "FINAL_CHAIN_EVM_REPORT_CONCRETE_MARKER_INVALID".to_string();
        return final_chain_execution_session_next(session);
    }
    if report.post_transaction_state_root == [0; 32] {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = "FINAL_CHAIN_EVM_REPORT_POST_TRANSACTION_ROOT_MISSING".to_string();
        return final_chain_execution_session_next(session);
    }
    if request.transactions.len() != report.results.len() {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = "FINAL_CHAIN_EVM_REPORT_RESULT_COUNT_MISMATCH".to_string();
        return final_chain_execution_session_next(session);
    }
    if report.status != FINAL_CHAIN_EVM_REPORT_STATUS_SUCCESS {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = "FINAL_CHAIN_EVM_REPORT_REJECTED".to_string();
        return final_chain_execution_session_next(session);
    }
    let mut cumulative_gas_used = FinalChainGas::ZERO;
    for (expected, actual) in request.transactions.iter().zip(report.results.iter()) {
        if expected.position != actual.position || expected.hash != actual.hash {
            session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
            session.error_code = "FINAL_CHAIN_EVM_REPORT_TRANSACTION_MISMATCH".to_string();
            return final_chain_execution_session_next(session);
        }
        if actual.status > 1 {
            session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
            session.error_code = "FINAL_CHAIN_EVM_REPORT_TRANSACTION_STATUS_INVALID".to_string();
            return final_chain_execution_session_next(session);
        }
        let has_error = !actual.code_error.is_empty() || !actual.consensus_error.is_empty();
        if (actual.status == 1) == has_error {
            session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
            session.error_code =
                "FINAL_CHAIN_EVM_REPORT_TRANSACTION_STATUS_ERROR_MISMATCH".to_string();
            return final_chain_execution_session_next(session);
        }
        cumulative_gas_used = match cumulative_gas_used.checked_add(actual.gas_used) {
            Some(value) => value,
            None => {
                session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
                session.error_code = "FINAL_CHAIN_EVM_REPORT_GAS_OVERFLOW".to_string();
                return final_chain_execution_session_next(session);
            }
        };
        if actual.cumulative_gas_used != cumulative_gas_used {
            session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
            session.error_code = "FINAL_CHAIN_EVM_REPORT_CUMULATIVE_GAS_MISMATCH".to_string();
            return final_chain_execution_session_next(session);
        }
        let receipt = rlp::Rlp::new(&actual.receipt_rlp);
        if !receipt.is_list() || receipt.item_count().is_err() {
            session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
            session.error_code = "FINAL_CHAIN_EVM_REPORT_RECEIPT_RLP_MALFORMED".to_string();
            return final_chain_execution_session_next(session);
        }
    }
    if report.cumulative_gas_used != cumulative_gas_used {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = "FINAL_CHAIN_EVM_REPORT_TOTAL_GAS_MISMATCH".to_string();
        return final_chain_execution_session_next(session);
    }
    let prepared_plan = if let Some(final_chain) = final_chain {
        let rewards_fact = match build_external_evm_rewards_fact(&session.request, request, &report)
        {
            Ok(fact) => fact,
            Err(error) => {
                session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
                session.error_code = format!("FINAL_CHAIN_EVM_REWARDS_FACT_INVALID: {error:#}");
                return final_chain_execution_session_next(session);
            }
        };
        match final_chain.plan_external_evm_rewards_stats(request.request_id, rewards_fact) {
            Ok(plan) => Some(plan),
            Err(error) => {
                session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
                session.error_code = format!("FINAL_CHAIN_EVM_REWARDS_PLAN_INVALID: {error:#}");
                return final_chain_execution_session_next(session);
            }
        }
    } else {
        None
    };
    let rewards_request =
        match build_external_evm_rewards_request(&session.request, request, &report) {
            Ok(request) => request,
            Err(error) => {
                session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
                session.error_code = format!("FINAL_CHAIN_EVM_REWARDS_REQUEST_INVALID: {error:#}");
                return final_chain_execution_session_next(session);
            }
        };
    let mut rewards_request = rewards_request;
    if let Some(plan) = prepared_plan.as_ref() {
        rewards_request.distribution_stats = plan.distribution_stats.clone();
    }
    session.report = Some(report);
    session.rewards_request = Some(rewards_request);
    session.prepared_rewards_stats_plan = prepared_plan;
    session.status = FINAL_CHAIN_EXECUTION_STATUS_WAITING_EXTERNAL_EVM_REWARDS;
    session.error_code.clear();
    final_chain_execution_session_next(session)
}
