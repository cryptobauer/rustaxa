//! Plans the native FinalChain header and commit from verified EVM results.

use super::*;

/// Non-mutating Rust plan for one concrete-EVM FinalChain commit.
///
/// Rust derives header and storage-publication facts from typed EVM and rewards
/// reports without touching `StateAPI`, `state_db/`, or FinalChain storage. The
/// exact prior, post-transaction, and post-rewards roots remain attached until
/// the concrete committed descriptor is validated.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FinalChainExternalEvmCommitPlan {
    pub request_id: [u8; 32],
    pub period: FinalChainBlockNumber,
    pub prior_state: FinalChainExternalEvmCommittedStateDescriptor,
    pub post_transaction_state_root: [u8; 32],
    pub post_rewards_state_root: [u8; 32],
    pub concrete_marker_rlp: Vec<u8>,
    pub concrete_plan_hash: [u8; 32],
    pub transactions_hash: [u8; 32],
    pub rewards_hash: [u8; 32],
    pub concrete_projection_rlp: Vec<u8>,
    pub concrete_projection_hash: [u8; 32],
    pub concrete_provenance_rlp: Vec<u8>,
    pub total_reward: Vec<u8>,
    pub transactions_root: [u8; 32],
    pub receipts_root: [u8; 32],
    pub header_log_bloom: FinalChainLogBloom,
    pub indexed_log_bloom: FinalChainLogBloom,
    pub receipts_rlp: Vec<u8>,
    pub encoded_receipts: Vec<Vec<u8>>,
    pub gas_used: FinalChainGas,
    pub executed_dag_blocks: u64,
    pub executed_transactions: u64,
    pub regular_transaction_count: u64,
    pub system_transaction_count: u64,
    pub error_code: String,
}

/// Validates external EVM rewards/state-root facts and builds a Rust commit
/// plan without mutating FinalChain storage.
///
/// The returned plan contains exact lifecycle roots, header roots, blooms,
/// receipt payloads, gas, and execution counters for the later Rust-owned
/// publication batch. The function intentionally does not call `StateAPI`,
/// write storage, or mark the session complete.
pub fn final_chain_execution_session_plan_external_evm_commit(
    session: &mut FinalChainExecutionSession,
    rewards_report: FinalChainEvmRewardsReport,
) -> FinalChainExternalEvmCommitPlan {
    if session.status != FINAL_CHAIN_EXECUTION_STATUS_WAITING_EXTERNAL_EVM_REWARDS {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = "FINAL_CHAIN_EVM_REWARDS_REPORT_UNEXPECTED".to_string();
        return rejected_external_evm_commit_plan(
            session.block_number,
            &session.metadata,
            session.error_code.clone(),
        );
    }
    let Some(evm_request) = session.evm_request.as_ref() else {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = "FINAL_CHAIN_EVM_REWARDS_REPORT_WITHOUT_REQUEST".to_string();
        return rejected_external_evm_commit_plan(
            session.block_number,
            &session.metadata,
            session.error_code.clone(),
        );
    };
    let Some(evm_report) = session.report.as_ref() else {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = "FINAL_CHAIN_EVM_REWARDS_REPORT_WITHOUT_EVM_REPORT".to_string();
        return rejected_external_evm_commit_plan(
            session.block_number,
            &session.metadata,
            session.error_code.clone(),
        );
    };
    if rewards_report.request_id != evm_request.request_id {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = "FINAL_CHAIN_EVM_REWARDS_REPORT_REQUEST_ID_MISMATCH".to_string();
        return rejected_external_evm_commit_plan(
            session.block_number,
            &session.metadata,
            session.error_code.clone(),
        );
    }
    if rewards_report.state_api_epoch != evm_request.state_api_epoch {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = "FINAL_CHAIN_EVM_REWARDS_REPORT_STATE_API_EPOCH_MISMATCH".to_string();
        return rejected_external_evm_commit_plan(
            session.block_number,
            &session.metadata,
            session.error_code.clone(),
        );
    }
    if rewards_report.period != session.block_number {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = "FINAL_CHAIN_EVM_REWARDS_REPORT_PERIOD_MISMATCH".to_string();
        return rejected_external_evm_commit_plan(
            session.block_number,
            &session.metadata,
            session.error_code.clone(),
        );
    }
    if rewards_report.status != FINAL_CHAIN_EVM_REWARDS_REPORT_STATUS_SUCCESS {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = "FINAL_CHAIN_EVM_REWARDS_REPORT_REJECTED".to_string();
        return rejected_external_evm_commit_plan(
            session.block_number,
            &session.metadata,
            session.error_code.clone(),
        );
    }
    if rewards_report.prior_state != evm_request.prior_state {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = "FINAL_CHAIN_EVM_REWARDS_REPORT_PRIOR_STATE_MISMATCH".to_string();
        return rejected_external_evm_commit_plan(
            session.block_number,
            &session.metadata,
            session.error_code.clone(),
        );
    }
    if rewards_report.post_transaction_state_root != evm_report.post_transaction_state_root {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code =
            "FINAL_CHAIN_EVM_REWARDS_REPORT_POST_TRANSACTION_ROOT_MISMATCH".to_string();
        return rejected_external_evm_commit_plan(
            session.block_number,
            &session.metadata,
            session.error_code.clone(),
        );
    }
    if rewards_report.concrete_marker_rlp != evm_request.concrete_marker_rlp
        || rewards_report.concrete_plan_hash != evm_request.concrete_plan_hash
        || rewards_report.transactions_hash != evm_request.transactions_hash
        || rewards_report.rewards_hash != evm_request.rewards_hash
    {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code =
            "FINAL_CHAIN_EVM_REWARDS_REPORT_CONCRETE_IDENTITY_MISMATCH".to_string();
        return rejected_external_evm_commit_plan(
            session.block_number,
            &session.metadata,
            session.error_code.clone(),
        );
    }
    if rewards_report.concrete_projection_hash
        != concrete_state_bytes_digest(&rewards_report.concrete_projection_rlp)
    {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = "FINAL_CHAIN_EVM_REWARDS_REPORT_PROJECTION_HASH_MISMATCH".to_string();
        return rejected_external_evm_commit_plan(
            session.block_number,
            &session.metadata,
            session.error_code.clone(),
        );
    }
    if rewards_report.post_rewards_state_root == [0; 32] {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = "FINAL_CHAIN_EVM_REWARDS_REPORT_POST_REWARDS_ROOT_MISSING".to_string();
        return rejected_external_evm_commit_plan(
            session.block_number,
            &session.metadata,
            session.error_code.clone(),
        );
    }
    if rewards_report.total_reward.len() > 32 {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = "FINAL_CHAIN_EVM_REWARDS_REPORT_TOTAL_REWARD_OVERSIZED".to_string();
        return rejected_external_evm_commit_plan(
            session.block_number,
            &session.metadata,
            session.error_code.clone(),
        );
    }
    if let Err(error) = validate_concrete_execution_results(
        &rewards_report.concrete_projection_rlp,
        &evm_report.results,
    ) {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = format!("FINAL_CHAIN_EVM_CONCRETE_RESULT_MISMATCH: {error:#}");
        return rejected_external_evm_commit_plan(
            session.block_number,
            &session.metadata,
            session.error_code.clone(),
        );
    }
    match build_external_evm_commit_plan(
        &session.request,
        &session.metadata,
        session.block_number,
        evm_request,
        evm_report,
        &rewards_report,
    ) {
        Ok(plan) => {
            session.external_evm_commit_plan = Some(plan.clone());
            session.status = FINAL_CHAIN_EXECUTION_STATUS_WAITING_EXTERNAL_EVM_PUBLICATION;
            session.error_code.clear();
            plan
        }
        Err(error) => {
            session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
            session.error_code = format!("FINAL_CHAIN_EVM_COMMIT_PLAN_INVALID: {error:#}");
            rejected_external_evm_commit_plan(
                session.block_number,
                &session.metadata,
                session.error_code.clone(),
            )
        }
    }
}

pub(crate) fn build_external_evm_commit_plan(
    request: &FinalChainExecutionRequest,
    metadata: &rustaxa_types::PbftBlockMetadata,
    block_number: FinalChainBlockNumber,
    evm_request: &FinalChainEvmExecutionRequest,
    evm_report: &FinalChainEvmExecutionReport,
    rewards_report: &FinalChainEvmRewardsReport,
) -> Result<FinalChainExternalEvmCommitPlan, anyhow::Error> {
    if evm_request.transactions.len() < request.transactions.len() {
        anyhow::bail!(
            "external EVM request has {} transaction(s), fewer than finalization request {}",
            evm_request.transactions.len(),
            request.transactions.len()
        );
    }
    let encoded_receipts = evm_report
        .results
        .iter()
        .map(validate_and_clone_external_evm_receipt)
        .collect::<Result<Vec<_>, _>>()?;
    let receipts_rlp = encode_receipts_rlp(&encoded_receipts);
    let header_log_bloom =
        block_log_bloom(evm_report.results.iter().flat_map(|result| &result.logs));
    let mut indexed_log_bloom = header_log_bloom;
    add_bloom_value(&mut indexed_log_bloom, metadata.author.as_bytes());
    Ok(FinalChainExternalEvmCommitPlan {
        request_id: evm_request.request_id,
        period: block_number,
        prior_state: evm_request.prior_state,
        post_transaction_state_root: evm_report.post_transaction_state_root,
        post_rewards_state_root: rewards_report.post_rewards_state_root,
        concrete_marker_rlp: rewards_report.concrete_marker_rlp.clone(),
        concrete_plan_hash: rewards_report.concrete_plan_hash,
        transactions_hash: rewards_report.transactions_hash,
        rewards_hash: rewards_report.rewards_hash,
        concrete_projection_rlp: rewards_report.concrete_projection_rlp.clone(),
        concrete_projection_hash: rewards_report.concrete_projection_hash,
        concrete_provenance_rlp: rewards_report.concrete_provenance_rlp.clone(),
        total_reward: rewards_report.total_reward.clone(),
        transactions_root: ordered_root(
            request
                .transactions
                .iter()
                .map(|transaction| transaction.rlp.as_slice())
                .chain(
                    evm_request.transactions[request.transactions.len()..]
                        .iter()
                        .map(|transaction| transaction.rlp.as_slice()),
                ),
        )
        .into(),
        receipts_root: ordered_root(encoded_receipts.iter().map(|receipt| receipt.as_slice()))
            .into(),
        header_log_bloom,
        indexed_log_bloom,
        receipts_rlp,
        encoded_receipts,
        gas_used: evm_report.cumulative_gas_used,
        executed_dag_blocks: request.finalized_dag_blocks.len() as u64,
        executed_transactions: evm_request.transactions.len() as u64,
        regular_transaction_count: request.transactions.len() as u64,
        system_transaction_count: evm_request.transactions.len() as u64
            - request.transactions.len() as u64,
        error_code: String::new(),
    })
}

fn rejected_external_evm_commit_plan(
    block_number: FinalChainBlockNumber,
    _metadata: &rustaxa_types::PbftBlockMetadata,
    error_code: String,
) -> FinalChainExternalEvmCommitPlan {
    FinalChainExternalEvmCommitPlan {
        period: block_number,
        error_code,
        ..Default::default()
    }
}

pub(super) fn commit_plan_post_transaction_root(
    session: &FinalChainExecutionSession,
) -> Result<[u8; 32], anyhow::Error> {
    session
        .external_evm_commit_plan
        .as_ref()
        .map(|plan| plan.post_transaction_state_root)
        .ok_or_else(|| anyhow::anyhow!("FINAL_CHAIN_CONCRETE_COMMIT_PLAN_MISSING"))
}

pub(super) fn commit_plan_post_rewards_root(
    session: &FinalChainExecutionSession,
) -> Result<[u8; 32], anyhow::Error> {
    session
        .external_evm_commit_plan
        .as_ref()
        .map(|plan| plan.post_rewards_state_root)
        .ok_or_else(|| anyhow::anyhow!("FINAL_CHAIN_CONCRETE_COMMIT_PLAN_MISSING"))
}
