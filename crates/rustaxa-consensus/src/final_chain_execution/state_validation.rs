//! Checks state commit identities and exact per-transaction results.

use super::*;

pub(super) fn validate_external_evm_state_commit_facts(
    session: &FinalChainExecutionSession,
    request: &FinalChainExternalEvmStateCommitRequest,
    error_prefix: &str,
) -> Result<(), String> {
    let commit_plan = session
        .external_evm_commit_plan
        .as_ref()
        .ok_or_else(|| format!("{error_prefix}_WITHOUT_COMMIT_PLAN"))?;
    let publication_plan = session
        .external_evm_publication_plan
        .as_ref()
        .ok_or_else(|| format!("{error_prefix}_WITHOUT_PUBLICATION_PLAN"))?;
    if request.request_id != commit_plan.request_id {
        return Err(format!("{error_prefix}_REQUEST_ID_MISMATCH"));
    }
    if let Some(evm_request) = session.evm_request.as_ref() {
        if request.state_api_epoch != evm_request.state_api_epoch {
            return Err(format!("{error_prefix}_STATE_API_EPOCH_MISMATCH"));
        }
    } else if request.state_api_epoch != 0 {
        return Err(format!("{error_prefix}_WITHOUT_EVM_REQUEST"));
    }
    if request.plan_id != publication_plan.plan_id {
        return Err(format!("{error_prefix}_PLAN_ID_MISMATCH"));
    }
    if request.period != session.block_number {
        return Err(format!("{error_prefix}_PERIOD_MISMATCH"));
    }
    if request.prior_state != commit_plan.prior_state {
        return Err(format!("{error_prefix}_PRIOR_STATE_MISMATCH"));
    }
    if request.post_transaction_state_root != commit_plan.post_transaction_state_root {
        return Err(format!("{error_prefix}_POST_TRANSACTION_ROOT_MISMATCH"));
    }
    if request.post_rewards_state_root != commit_plan.post_rewards_state_root {
        return Err(format!("{error_prefix}_POST_REWARDS_ROOT_MISMATCH"));
    }
    if request.publication_block_hash != publication_plan.block_hash {
        return Err(format!("{error_prefix}_BLOCK_HASH_MISMATCH"));
    }
    if request.concrete_marker_rlp != commit_plan.concrete_marker_rlp
        || request.concrete_marker_rlp != publication_plan.concrete_marker_rlp
    {
        return Err(format!("{error_prefix}_CONCRETE_MARKER_MISMATCH"));
    }
    if request.concrete_projection_rlp != commit_plan.concrete_projection_rlp
        || request.concrete_projection_rlp != publication_plan.concrete_projection_rlp
        || request.concrete_projection_hash != commit_plan.concrete_projection_hash
        || request.concrete_projection_hash != publication_plan.concrete_projection_hash
        || request.concrete_projection_hash
            != concrete_state_bytes_digest(&request.concrete_projection_rlp)
    {
        return Err(format!("{error_prefix}_CONCRETE_PROJECTION_MISMATCH"));
    }
    if request.concrete_provenance_rlp != commit_plan.concrete_provenance_rlp
        || request.concrete_provenance_rlp != publication_plan.concrete_provenance_rlp
    {
        return Err(format!("{error_prefix}_CONCRETE_PROVENANCE_MISMATCH"));
    }
    let marker = decode_concrete_execution_marker(&request.concrete_marker_rlp)
        .map_err(|_| format!("{error_prefix}_CONCRETE_MARKER_INVALID"))?;
    let provenance = decode_concrete_state_provenance(&request.concrete_provenance_rlp)
        .map_err(|_| format!("{error_prefix}_CONCRETE_PROVENANCE_INVALID"))?;
    if provenance.identity != marker.identity
        || provenance.generation != marker.generation
        || provenance.plan_hash != marker.plan_hash
        || provenance.committed_state.period != request.period.as_u64()
        || provenance.committed_state.root != request.post_rewards_state_root
        || provenance.projection_hash != request.concrete_projection_hash
    {
        return Err(format!("{error_prefix}_CONCRETE_LINEAGE_MISMATCH"));
    }
    Ok(())
}

/// Validates unmodified leaf result facts before classifying ambiguous commits.
///
/// Committed reports must carry the exact expected descriptor; rejected reports
/// may omit it so the caller can reread durable state. Runtime identity, durable
/// intent and provenance checks remain independent of later lifecycle acceptance.
pub(super) fn validate_external_evm_state_commit_result_facts(
    intent: &FinalChainExternalEvmStateCommitIntent,
    commit_plan: &FinalChainExternalEvmCommitPlan,
    result: &FinalChainExternalEvmStateCommitResult,
) -> Result<(), &'static str> {
    if result.request_id != intent.request_id {
        return Err("FINAL_CHAIN_EVM_STATE_COMMIT_RESULT_REQUEST_ID_MISMATCH");
    }
    if result.state_api_epoch != intent.state_api_epoch {
        return Err("FINAL_CHAIN_EVM_STATE_COMMIT_RESULT_STATE_API_EPOCH_MISMATCH");
    }
    if result.status == FINAL_CHAIN_EVM_LIFECYCLE_STATUS_COMMITTED
        && result.committed_state
            != Some(FinalChainExternalEvmCommittedStateDescriptor {
                period: intent.period,
                state_root: intent.post_rewards_state_root,
            })
    {
        return Err("FINAL_CHAIN_STATE_COMMIT_DESCRIPTOR_MISMATCH");
    }
    if result.plan_id != intent.plan_id {
        return Err("FINAL_CHAIN_EVM_STATE_COMMIT_RESULT_PLAN_ID_MISMATCH");
    }
    if result.period != intent.period {
        return Err("FINAL_CHAIN_EVM_STATE_COMMIT_RESULT_PERIOD_MISMATCH");
    }
    if result.publication_block_hash != intent.publication_block_hash {
        return Err("FINAL_CHAIN_EVM_STATE_COMMIT_RESULT_BLOCK_HASH_MISMATCH");
    }
    if result.prior_state != commit_plan.prior_state {
        return Err("FINAL_CHAIN_EVM_STATE_COMMIT_RESULT_PRIOR_STATE_MISMATCH");
    }
    if result.post_transaction_state_root != commit_plan.post_transaction_state_root {
        return Err("FINAL_CHAIN_EVM_STATE_COMMIT_RESULT_POST_TRANSACTION_ROOT_MISMATCH");
    }
    if result.post_rewards_state_root != commit_plan.post_rewards_state_root {
        return Err("FINAL_CHAIN_EVM_STATE_COMMIT_RESULT_POST_REWARDS_ROOT_MISMATCH");
    }
    if result.concrete_marker_rlp != intent.concrete_marker_rlp
        || result.concrete_projection_rlp != intent.concrete_projection_rlp
        || result.concrete_projection_hash != intent.concrete_projection_hash
        || result.concrete_provenance_rlp != intent.concrete_provenance_rlp
    {
        return Err("FINAL_CHAIN_EVM_STATE_COMMIT_RESULT_CONCRETE_IDENTITY_MISMATCH");
    }
    let Ok(provenance) = decode_concrete_state_provenance(&result.concrete_provenance_rlp) else {
        return Err("FINAL_CHAIN_EVM_STATE_COMMIT_RESULT_PROVENANCE_INVALID");
    };
    if provenance.projection_hash != result.concrete_projection_hash
        || provenance.committed_state.period != result.period.as_u64()
        || provenance.committed_state.root != result.post_rewards_state_root
    {
        return Err("FINAL_CHAIN_EVM_STATE_COMMIT_RESULT_PROVENANCE_MISMATCH");
    }
    Ok(())
}

/// Binds every output-only host execution result to StateAPI's canonical
/// six-field `vm.ExecutionResult` projection before receipt/header planning.
///
/// StateAPI is authoritative for concrete execution while the host report is
/// the source used to build receipts and the block header. This comparison
/// therefore covers every transaction kind, including arbitrary EVM calls and
/// system transactions that Rust does not execute natively. Malformed RLP,
/// missing effects, and any semantic disagreement fail closed.
pub(super) fn validate_concrete_execution_results(
    concrete_projection_rlp: &[u8],
    reported_results: &[FinalChainEvmTransactionResult],
) -> Result<(), anyhow::Error> {
    let projection = decode_concrete_state_projection(concrete_projection_rlp)
        .context("FINAL_CHAIN_CONCRETE_RESULT_PROJECTION_INVALID")?;
    ensure!(
        projection.transaction_effects.len() == reported_results.len(),
        "FINAL_CHAIN_CONCRETE_RESULT_COUNT_MISMATCH"
    );
    for (effect, reported) in projection.transaction_effects.iter().zip(reported_results) {
        let result = rlp::Rlp::new(&effect.execution_result_rlp);
        ensure!(
            result.is_list() && result.item_count()? == 6,
            "FINAL_CHAIN_CONCRETE_EXECUTION_RESULT_FIELD_COUNT_MISMATCH"
        );
        let output: Vec<u8> = result.val_at(0)?;
        let new_contract_bytes = result.at(1)?.data()?;
        ensure!(
            new_contract_bytes.len() == 20,
            "FINAL_CHAIN_CONCRETE_EXECUTION_RESULT_CONTRACT_ADDRESS_SIZE_MISMATCH"
        );
        let mut new_contract_address = [0u8; 20];
        new_contract_address.copy_from_slice(new_contract_bytes);
        let new_contract_address =
            (new_contract_address != [0; 20]).then_some(new_contract_address);
        let mut logs = Vec::new();
        for encoded_log in result.at(2)?.iter() {
            ensure!(
                encoded_log.item_count()? == 3,
                "FINAL_CHAIN_CONCRETE_EXECUTION_RESULT_LOG_FIELD_COUNT_MISMATCH"
            );
            let address_bytes = encoded_log.at(0)?.data()?;
            ensure!(
                address_bytes.len() == 20,
                "FINAL_CHAIN_CONCRETE_EXECUTION_RESULT_LOG_ADDRESS_SIZE_MISMATCH"
            );
            let mut address = [0u8; 20];
            address.copy_from_slice(address_bytes);
            let mut topics = Vec::new();
            for encoded_topic in encoded_log.at(1)?.iter() {
                let topic_bytes = encoded_topic.data()?;
                ensure!(
                    topic_bytes.len() == 32,
                    "FINAL_CHAIN_CONCRETE_EXECUTION_RESULT_LOG_TOPIC_SIZE_MISMATCH"
                );
                let mut topic = [0u8; 32];
                topic.copy_from_slice(topic_bytes);
                topics.push(FinalChainEvmLogTopic { topic });
            }
            logs.push(FinalChainEvmLog {
                address,
                topics,
                data: encoded_log.val_at(2)?,
            });
        }
        let gas_used: u64 = result.val_at(3)?;
        let code_error: String = result.val_at(4)?;
        let consensus_error: String = result.val_at(5)?;
        let status = u8::from(code_error.is_empty() && consensus_error.is_empty());
        let mut canonical = rlp::RlpStream::new_list(6);
        canonical.append(&output);
        canonical.append(&new_contract_bytes);
        canonical.begin_list(logs.len());
        for log in &logs {
            canonical.begin_list(3);
            canonical.append(&log.address.as_slice());
            canonical.begin_list(log.topics.len());
            for topic in &log.topics {
                canonical.append(&topic.topic.as_slice());
            }
            canonical.append(&log.data);
        }
        canonical.append(&gas_used);
        canonical.append(&code_error);
        canonical.append(&consensus_error);
        ensure!(
            canonical.out().as_ref() == effect.execution_result_rlp,
            "FINAL_CHAIN_CONCRETE_EXECUTION_RESULT_NON_CANONICAL"
        );

        ensure!(
            status == reported.status,
            "FINAL_CHAIN_CONCRETE_EXECUTION_RESULT_STATUS_MISMATCH"
        );
        ensure!(
            gas_used == reported.gas_used.as_u64(),
            "FINAL_CHAIN_CONCRETE_EXECUTION_RESULT_GAS_MISMATCH"
        );
        ensure!(
            logs == reported.logs,
            "FINAL_CHAIN_CONCRETE_EXECUTION_RESULT_LOGS_MISMATCH"
        );
        ensure!(
            new_contract_address == reported.new_contract_address,
            "FINAL_CHAIN_CONCRETE_EXECUTION_RESULT_CONTRACT_ADDRESS_MISMATCH"
        );
        ensure!(
            output == reported.output,
            "FINAL_CHAIN_CONCRETE_EXECUTION_RESULT_OUTPUT_MISMATCH"
        );
        ensure!(
            code_error == reported.code_error,
            "FINAL_CHAIN_CONCRETE_EXECUTION_RESULT_CODE_ERROR_MISMATCH"
        );
        ensure!(
            consensus_error == reported.consensus_error,
            "FINAL_CHAIN_CONCRETE_EXECUTION_RESULT_CONSENSUS_ERROR_MISMATCH"
        );
    }
    Ok(())
}
