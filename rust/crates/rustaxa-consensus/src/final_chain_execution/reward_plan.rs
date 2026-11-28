//! Binds external execution results to native reward facts and statistics.

use super::*;

/// Rewards request emitted after a valid external EVM execution report.
///
/// The request keeps rewards outside FinalChain execution while giving the
/// future C++/Rust executor adapter enough deterministic facts to run the same
/// post-transaction rewards distribution boundary as legacy C++.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FinalChainEvmRewardsRequest {
    pub request_id: [u8; 32],
    pub state_api_epoch: u64,
    pub period: FinalChainBlockNumber,
    pub prior_state: FinalChainExternalEvmCommittedStateDescriptor,
    pub post_transaction_state_root: [u8; 32],
    pub concrete_marker_rlp: Vec<u8>,
    pub concrete_plan_hash: [u8; 32],
    pub transactions_hash: [u8; 32],
    pub rewards_hash: [u8; 32],
    pub block_author: [u8; 20],
    pub block_gas_used: FinalChainGas,
    pub transaction_gas_used: Vec<FinalChainGas>,
    pub transaction_fees: Vec<Vec<u8>>,
    pub finalized_dag_block_count: u64,
    /// Legacy-compatible per-period `BlockStats` RLP selected by the
    /// FinalChain-owned rewards runtime for this distribution boundary.
    pub distribution_stats: Vec<RewardsStatsPeriodRlp>,
}

/// Rewards-stat plan prepared by FinalChain for one exact external-EVM session.
///
/// The expected head and runtime generation prevent a plan from being reused
/// after another finalization advances either durable storage or the live
/// rewards cache. The storage mutation remains session-owned until publication.
/// External Rust leaves may borrow this opaque plan for staged native rewards;
/// they cannot construct it, inspect its storage mutation, or publish it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FinalChainPreparedExternalEvmRewardsStatsPlan {
    pub(crate) request_id: [u8; 32],
    pub(crate) period: FinalChainBlockNumber,
    pub(crate) expected_prior_head: FinalChainBlockNumber,
    pub(crate) expected_runtime_generation: u64,
    pub(crate) distribution_stats: Vec<RewardsStatsPeriodRlp>,
    pub(crate) storage_update: FinalChainExternalEvmRewardsStatsUpdate,
}

/// Rewards/state-root facts returned by the external EVM executor boundary.
///
/// `state_root` is the post-rewards root that will eventually enter the
/// FinalChain block header. `total_reward` is the legacy total-reward header
/// field encoded as an unsigned big-endian integer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FinalChainEvmRewardsReport {
    pub request_id: [u8; 32],
    pub state_api_epoch: u64,
    pub period: FinalChainBlockNumber,
    pub status: u8,
    pub prior_state: FinalChainExternalEvmCommittedStateDescriptor,
    pub post_transaction_state_root: [u8; 32],
    pub post_rewards_state_root: [u8; 32],
    pub concrete_marker_rlp: Vec<u8>,
    pub concrete_plan_hash: [u8; 32],
    pub transactions_hash: [u8; 32],
    pub rewards_hash: [u8; 32],
    /// Canonical 13-field StateAPI projection after rewards preparation.
    pub concrete_projection_rlp: Vec<u8>,
    pub concrete_projection_hash: [u8; 32],
    pub concrete_provenance_rlp: Vec<u8>,
    pub total_reward: Vec<u8>,
}

pub(super) fn session_external_evm_rewards_stats_plan(
    session: &FinalChainExecutionSession,
) -> Result<&FinalChainPreparedExternalEvmRewardsStatsPlan, anyhow::Error> {
    let plan = session
        .prepared_rewards_stats_plan
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("FINAL_CHAIN_EVM_REWARDS_STATS_PLAN_MISSING"))?;
    let evm_request = session
        .evm_request
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("FINAL_CHAIN_EVM_REWARDS_STATS_REQUEST_MISSING"))?;
    if plan.request_id != evm_request.request_id
        || plan.period != evm_request.period
        || plan.period != session.block_number
    {
        anyhow::bail!("FINAL_CHAIN_EVM_REWARDS_STATS_SESSION_MISMATCH");
    }
    Ok(plan)
}

/// Attaches rewards-stat cache publication facts to an external-EVM plan.
///
/// The session planner derives all header, receipt, bloom, and transaction
/// publication facts before the C++ executor distributes rewards. The executor
/// then supplies the Rust rewards-stat cache mutation through this helper so
/// the final plan id covers the complete Rust storage batch.
fn final_chain_external_evm_publication_plan_with_rewards_stats(
    mut plan: FinalChainExternalEvmPublicationPlan,
    rewards_stats_update: FinalChainExternalEvmRewardsStatsUpdate,
) -> FinalChainExternalEvmPublicationPlan {
    plan.rewards_stats_update = rewards_stats_update;
    plan.plan_id = final_chain_external_evm_publication_plan_id(&plan);
    plan
}

/// Attaches rewards-stat facts to the session-owned external-EVM publication
/// plan and returns the rehashed plan.
///
/// This must run after publication planning and before lifecycle reporting so
/// lifecycle validation and storage publication agree on the same full plan id.
pub fn final_chain_execution_session_attach_external_evm_rewards_stats(
    session: &mut FinalChainExecutionSession,
    rewards_stats_update: FinalChainExternalEvmRewardsStatsUpdate,
) -> FinalChainExternalEvmPublicationPlan {
    if session.status != FINAL_CHAIN_EXECUTION_STATUS_WAITING_EXTERNAL_EVM_LIFECYCLE {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = "FINAL_CHAIN_EVM_REWARDS_STATS_UNEXPECTED".to_string();
        return rejected_external_evm_publication_plan(
            session.block_number,
            &session.metadata,
            session.error_code.clone(),
        );
    }
    let Some(publication_plan) = session.external_evm_publication_plan.take() else {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = "FINAL_CHAIN_EVM_REWARDS_STATS_WITHOUT_PUBLICATION_PLAN".to_string();
        return rejected_external_evm_publication_plan(
            session.block_number,
            &session.metadata,
            session.error_code.clone(),
        );
    };

    let publication_plan = final_chain_external_evm_publication_plan_with_rewards_stats(
        publication_plan,
        rewards_stats_update,
    );
    session.external_evm_publication_plan = Some(publication_plan.clone());
    publication_plan
}

pub(super) fn build_external_evm_rewards_request(
    finalization_request: &FinalChainExecutionRequest,
    request: &FinalChainEvmExecutionRequest,
    report: &FinalChainEvmExecutionReport,
) -> Result<FinalChainEvmRewardsRequest, anyhow::Error> {
    let mut transaction_gas_used = Vec::with_capacity(report.results.len());
    let mut transaction_fees = Vec::with_capacity(report.results.len());
    for (transaction, result) in request.transactions.iter().zip(report.results.iter()) {
        let fee = transaction
            .gas_price
            .checked_fee(result.gas_used)
            .ok_or_else(|| anyhow::anyhow!("external EVM transaction fee overflow"))?;
        transaction_gas_used.push(result.gas_used);
        transaction_fees.push(u256_to_big_endian(fee));
    }
    Ok(FinalChainEvmRewardsRequest {
        request_id: request.request_id,
        state_api_epoch: request.state_api_epoch,
        period: request.period,
        prior_state: request.prior_state,
        post_transaction_state_root: report.post_transaction_state_root,
        concrete_marker_rlp: request.concrete_marker_rlp.clone(),
        concrete_plan_hash: request.concrete_plan_hash,
        transactions_hash: request.transactions_hash,
        rewards_hash: request.rewards_hash,
        block_author: request.block_author,
        block_gas_used: report.cumulative_gas_used,
        transaction_gas_used,
        transaction_fees,
        finalized_dag_block_count: finalization_request.finalized_dag_blocks.len() as u64,
        distribution_stats: Vec::new(),
    })
}

pub(super) fn build_external_evm_rewards_fact(
    finalization_request: &FinalChainExecutionRequest,
    request: &FinalChainEvmExecutionRequest,
    report: &FinalChainEvmExecutionReport,
) -> Result<FinalizedRewardsPeriodFact, anyhow::Error> {
    let dpos_eligible_total_vote_count = finalization_request
        .cert_votes
        .first()
        .map(|vote| vote.period.saturating_sub(1));
    Ok(FinalizedRewardsPeriodFact {
        period: request.period.as_u64(),
        block_author: H160::from(request.block_author),
        blocks_per_year: finalization_request.blocks_per_year,
        // FinalChain replaces this placeholder from its period-keyed DPoS
        // snapshot before invoking the storage-free planner.
        dpos_eligible_total_vote_count: dpos_eligible_total_vote_count.unwrap_or_default(),
        transactions: request
            .transactions
            .iter()
            .zip(&report.results)
            .map(|(transaction, result)| RewardTransactionFact {
                hash: H256::from(transaction.hash),
                gas_price: transaction.gas_price.as_u256(),
                gas_used: result.gas_used,
            })
            .collect(),
        dag_blocks: finalization_request
            .finalized_dag_blocks
            .iter()
            .map(|block| RewardDagBlockFact {
                author: H160::from(block.author),
                difficulty: block.difficulty,
                transaction_hashes: block
                    .transaction_hashes
                    .iter()
                    .copied()
                    .map(H256::from)
                    .collect(),
            })
            .collect(),
        cert_votes: finalization_request.cert_votes.clone(),
    })
}
