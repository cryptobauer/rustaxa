//! Persists pending publication and commits its verified native storage writes.

use super::*;

/// Publishes the session-owned external-EVM FinalChain storage batch.
///
/// The session must first expose
/// `FINAL_CHAIN_EXECUTION_ACTION_PUBLISH_EXTERNAL_EVM_STORAGE` after successful
/// lifecycle validation. Rust uses the plan and ready decision stored in the
/// session, calls the lower-level FinalChain storage primitive, and then marks
/// the session complete for applied/already-applied reports or rejected for any
/// rejected publication report. EVM execution, rewards distribution, and
/// `StateAPI` lifecycle ownership remain outside Rust.
pub fn final_chain_execution_session_publish_external_evm_publication(
    final_chain: &FinalChain,
    session: &mut FinalChainExecutionSession,
) -> Result<FinalChainExternalEvmPublicationReport, anyhow::Error> {
    if session.status != FINAL_CHAIN_EXECUTION_STATUS_WAITING_EXTERNAL_EVM_STORAGE_PUBLICATION {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = "FINAL_CHAIN_EVM_STORAGE_PUBLICATION_UNEXPECTED".to_string();
        return Ok(rejected_session_external_evm_publication_report(
            session,
            session.error_code.clone(),
        ));
    }
    let Some(publication_plan) = session.external_evm_publication_plan.clone() else {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = "FINAL_CHAIN_EVM_STORAGE_PUBLICATION_WITHOUT_PLAN".to_string();
        return Ok(rejected_session_external_evm_publication_report(
            session,
            session.error_code.clone(),
        ));
    };
    let Some(decision) = session.external_evm_commit_decision.clone() else {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = "FINAL_CHAIN_EVM_STORAGE_PUBLICATION_WITHOUT_DECISION".to_string();
        return Ok(rejected_session_external_evm_publication_report(
            session,
            session.error_code.clone(),
        ));
    };

    let scheduler_binding = session.reward_scheduler_publication_binding;
    let scheduler_required = session
        .external_evm_state_commit_intent
        .as_ref()
        .is_some_and(|intent| intent.state_api_epoch != 0);
    if scheduler_required && scheduler_binding.is_none() {
        anyhow::bail!("FINAL_CHAIN_REWARD_SCHEDULER_PUBLICATION_BINDING_MISSING");
    }
    let report = if let Some(binding) = scheduler_binding {
        final_chain.publish_external_evm_publication_with_reward_scheduler(
            publication_plan,
            decision,
            binding,
        )?
    } else {
        final_chain.publish_external_evm_publication(publication_plan, decision)?
    };
    match report.status {
        FINAL_CHAIN_EVM_PUBLICATION_STATUS_APPLIED
        | FINAL_CHAIN_EVM_PUBLICATION_STATUS_ALREADY_APPLIED => {
            if report.error_code.is_empty() {
                session.status = FINAL_CHAIN_EXECUTION_STATUS_COMPLETE;
                session.error_code.clear();
            } else {
                session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
                session.error_code = format!(
                    "FINAL_CHAIN_EVM_STORAGE_PUBLICATION_APPLIED_WITH_ERROR: {}",
                    report.error_code
                );
            }
        }
        FINAL_CHAIN_EVM_PUBLICATION_STATUS_REJECTED => {
            session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
            session.error_code = if report.error_code.is_empty() {
                "FINAL_CHAIN_EVM_STORAGE_PUBLICATION_REJECTED".to_string()
            } else {
                report.error_code.clone()
            };
        }
        _ => {
            session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
            session.error_code = if report.error_code.is_empty() {
                "FINAL_CHAIN_EVM_STORAGE_PUBLICATION_STATUS_INVALID".to_string()
            } else {
                format!(
                    "FINAL_CHAIN_EVM_STORAGE_PUBLICATION_STATUS_INVALID: {}",
                    report.error_code
                )
            };
        }
    }
    Ok(report)
}

/// Persists the session-owned external-EVM pending publication recovery marker.
///
/// Callers must invoke this after Rust returns a ready state-commit intent and
/// before calling `StateAPI::transition_state_commit()`. The marker does not
/// authorize publication by itself; restart recovery still requires the C++
/// StateAPI committed descriptor to match the marker period and post-rewards
/// state root exactly.
pub fn final_chain_execution_session_persist_external_evm_pending_publication(
    final_chain: &FinalChain,
    session: &mut FinalChainExecutionSession,
) -> Result<FinalChainExternalEvmPublicationReport, anyhow::Error> {
    if session.status != FINAL_CHAIN_EXECUTION_STATUS_WAITING_EXTERNAL_EVM_STATE_COMMIT {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = "FINAL_CHAIN_EVM_PENDING_PUBLICATION_UNEXPECTED".to_string();
        return Ok(rejected_session_external_evm_publication_report(
            session,
            session.error_code.clone(),
        ));
    }
    let Some(publication_plan) = session.external_evm_publication_plan.clone() else {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = "FINAL_CHAIN_EVM_PENDING_PUBLICATION_WITHOUT_PLAN".to_string();
        return Ok(rejected_session_external_evm_publication_report(
            session,
            session.error_code.clone(),
        ));
    };
    let Some(commit_plan) = session.external_evm_commit_plan.as_ref() else {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = "FINAL_CHAIN_EVM_PENDING_PUBLICATION_WITHOUT_COMMIT_PLAN".to_string();
        return Ok(rejected_session_external_evm_publication_report(
            session,
            session.error_code.clone(),
        ));
    };
    let Some(intent) = session.external_evm_state_commit_intent.clone() else {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code =
            "FINAL_CHAIN_EVM_PENDING_PUBLICATION_WITHOUT_STATE_COMMIT_INTENT".to_string();
        return Ok(rejected_session_external_evm_publication_report(
            session,
            session.error_code.clone(),
        ));
    };
    let pending_marker = external_evm_pending_publication_marker(
        publication_plan,
        intent.clone(),
        commit_plan.post_transaction_state_root,
        commit_plan.post_rewards_state_root,
    );
    let report = if intent.state_api_epoch != 0 {
        let prepared = session
            .prepared_reward_scheduler_successor
            .ok_or_else(|| anyhow::anyhow!("FINAL_CHAIN_REWARD_SCHEDULER_SUCCESSOR_MISSING"))?;
        let marker = decode_concrete_execution_marker(&intent.concrete_marker_rlp)
            .context("FINAL_CHAIN_REWARD_SCHEDULER_MARKER_INVALID")?;
        let binding =
            crate::final_chain::reward_scheduler::FinalChainRewardSchedulerPublicationBinding {
                request_id: intent.request_id,
                expected_parent: intent.prior_state.period,
                period: intent.period,
                state_api_epoch: intent.state_api_epoch,
                concrete_database_id: marker.identity.database_id,
                concrete_generation: marker.generation,
                concrete_projection_hash: intent.concrete_projection_hash,
                publication_plan_id: intent.plan_id,
            };
        session.reward_scheduler_publication_binding = Some(binding);
        final_chain.arm_reward_scheduler_and_write_pending_publication(
            prepared,
            binding,
            pending_marker,
        )?
    } else {
        final_chain.write_external_evm_pending_publication_marker(pending_marker)?
    };
    if report.status == FINAL_CHAIN_EVM_PUBLICATION_STATUS_APPLIED && report.error_code.is_empty() {
        session.error_code.clear();
    } else {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = if report.error_code.is_empty() {
            "FINAL_CHAIN_EVM_PENDING_PUBLICATION_REJECTED".to_string()
        } else {
            report.error_code.clone()
        };
    }
    Ok(report)
}

fn rejected_session_external_evm_publication_report(
    session: &FinalChainExecutionSession,
    error_code: impl Into<String>,
) -> FinalChainExternalEvmPublicationReport {
    let (request_id, plan_id, block_hash) = session
        .external_evm_publication_plan
        .as_ref()
        .map(|plan| (plan.request_id, plan.plan_id, plan.block_hash))
        .unwrap_or_default();
    FinalChainExternalEvmPublicationReport {
        request_id,
        plan_id,
        period: session.block_number,
        block_hash,
        dpos_snapshot_status: FINAL_CHAIN_EVM_PUBLICATION_SNAPSHOT_STATUS_NOT_EVALUATED,
        account_snapshot_status: FINAL_CHAIN_EVM_PUBLICATION_SNAPSHOT_STATUS_NOT_EVALUATED,
        status: FINAL_CHAIN_EVM_PUBLICATION_STATUS_REJECTED,
        error_code: error_code.into(),
        ..Default::default()
    }
}
