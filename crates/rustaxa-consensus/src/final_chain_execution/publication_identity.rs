//! Derives stable identities for concrete execution, rewards, lifecycle, and publication.

use super::*;

pub(crate) fn final_chain_external_evm_publication_plan_id(
    plan: &FinalChainExternalEvmPublicationPlan,
) -> [u8; 32] {
    use tiny_keccak::{Hasher, Keccak};

    let mut hasher = Keccak::v256();
    hasher.update(b"rustaxa-final-chain-external-evm-publication-plan-v3");
    hasher.update(&plan.request_id);
    hasher.update(&plan.period.as_u64().to_be_bytes());
    hasher.update(&plan.block_hash);
    hash_bytes_with_len(&mut hasher, &plan.block_header_rlp);
    hash_bytes_with_len(&mut hasher, &plan.stored_header_rlp);
    hash_bytes_with_len(&mut hasher, &plan.receipts_rlp);
    hash_bytes_with_len(&mut hasher, plan.indexed_log_bloom.as_ref());
    hash_bytes_with_len(&mut hasher, &plan.system_transaction_hashes_rlp);
    hasher.update(&(plan.transaction_publications.len() as u64).to_be_bytes());
    for publication in &plan.transaction_publications {
        hasher.update(&publication.transaction_hash);
        hasher.update(&publication.position.as_u32().to_be_bytes());
        hasher.update(&[u8::from(publication.is_system)]);
        if !publication.transaction_rlp.is_empty() {
            hash_bytes_with_len(&mut hasher, &publication.transaction_rlp);
        }
        hash_bytes_with_len(&mut hasher, &publication.receipt_rlp);
    }
    hasher.update(&plan.executed_dag_blocks.to_be_bytes());
    hasher.update(&plan.executed_transactions.to_be_bytes());
    if plan.proposal_period_dag_level_update.has_update {
        hasher.update(b"proposal-period-dag-level");
        hasher.update(&plan.proposal_period_dag_level_update.level.to_be_bytes());
    }
    hasher.update(
        &plan
            .rewards_stats_update
            .current_period
            .as_u64()
            .to_be_bytes(),
    );
    hasher.update(&[u8::from(plan.rewards_stats_update.cache_current_period)]);
    hasher.update(&[u8::from(plan.rewards_stats_update.clear_cached_stats)]);
    hash_bytes_with_len(
        &mut hasher,
        &plan.rewards_stats_update.current_block_stats_rlp,
    );
    hash_bytes_with_len(&mut hasher, &plan.dpos_snapshot_rlp);
    hash_bytes_with_len(&mut hasher, &plan.account_snapshot_rlp);
    hash_bytes_with_len(&mut hasher, &plan.concrete_marker_rlp);
    hash_bytes_with_len(&mut hasher, &plan.concrete_projection_rlp);
    hasher.update(&plan.concrete_projection_hash);
    hash_bytes_with_len(&mut hasher, &plan.concrete_provenance_rlp);

    let mut plan_id = [0u8; 32];
    hasher.finalize(&mut plan_id);
    plan_id
}

pub(crate) fn final_chain_external_evm_commit_decision_id(
    request_id: [u8; 32],
    plan_id: [u8; 32],
    period: FinalChainBlockNumber,
    publication_block_hash: [u8; 32],
) -> [u8; 32] {
    use tiny_keccak::{Hasher, Keccak};

    let mut hasher = Keccak::v256();
    hasher.update(b"rustaxa-final-chain-external-evm-commit-decision-v1");
    hasher.update(&request_id);
    hasher.update(&plan_id);
    hasher.update(&period.as_u64().to_be_bytes());
    hasher.update(&publication_block_hash);

    let mut decision_id = [0u8; 32];
    hasher.finalize(&mut decision_id);
    decision_id
}

/// Derives the durable identity for one exact concrete-state lifecycle.
///
/// Unlike a publication plan id, this identity also covers the prior,
/// post-transaction, and post-rewards roots. It is therefore suitable for
/// correlating a pending marker with restart recovery observations.
pub(crate) fn final_chain_external_evm_lifecycle_id(
    request_id: [u8; 32],
    plan_id: [u8; 32],
    period: FinalChainBlockNumber,
    publication_block_hash: [u8; 32],
    prior_state: FinalChainExternalEvmCommittedStateDescriptor,
    post_transaction_state_root: [u8; 32],
    post_rewards_state_root: [u8; 32],
) -> [u8; 32] {
    use tiny_keccak::{Hasher, Keccak};

    let mut hasher = Keccak::v256();
    hasher.update(b"rustaxa-final-chain-external-evm-lifecycle-v1");
    hasher.update(&request_id);
    hasher.update(&plan_id);
    hasher.update(&period.as_u64().to_be_bytes());
    hasher.update(&publication_block_hash);
    hasher.update(&prior_state.period.as_u64().to_be_bytes());
    hasher.update(&prior_state.state_root);
    hasher.update(&post_transaction_state_root);
    hasher.update(&post_rewards_state_root);
    let mut lifecycle_id = [0; 32];
    hasher.finalize(&mut lifecycle_id);
    lifecycle_id
}

fn hash_bytes_with_len(hasher: &mut impl tiny_keccak::Hasher, bytes: &[u8]) {
    hasher.update(&(bytes.len() as u64).to_be_bytes());
    hasher.update(bytes);
}

pub(super) fn concrete_transactions_hash(
    transactions: &[FinalChainEvmTransactionInput],
) -> [u8; 32] {
    let mut stream = rlp::RlpStream::new_list(transactions.len());
    for transaction in transactions {
        stream.append(&transaction.rlp);
    }
    concrete_state_bytes_digest(&stream.out())
}

pub(super) fn concrete_rewards_plan_hash(
    request: &FinalChainExecutionRequest,
    evm_request: &FinalChainEvmExecutionRequest,
) -> [u8; 32] {
    use tiny_keccak::{Hasher, Keccak};

    let mut hasher = Keccak::v256();
    hasher.update(b"rustaxa-final-chain-concrete-rewards-plan-v1");
    hasher.update(&evm_request.request_id);
    hasher.update(&request.blocks_per_year.to_be_bytes());
    hasher.update(&(request.finalized_dag_blocks.len() as u64).to_be_bytes());
    for block in &request.finalized_dag_blocks {
        hasher.update(&block.author);
        hasher.update(&block.difficulty.to_be_bytes());
        for transaction_hash in &block.transaction_hashes {
            hasher.update(transaction_hash);
        }
    }
    for vote in &request.cert_votes {
        hasher.update(&vote.period.to_be_bytes());
        hasher.update(vote.voter.as_bytes());
        hasher.update(&vote.weight.to_be_bytes());
    }
    let mut hash = [0; 32];
    hasher.finalize(&mut hash);
    hash
}

pub(super) fn concrete_execution_plan_hash(
    request_id: [u8; 32],
    period: FinalChainBlockNumber,
    prior_state: FinalChainExternalEvmCommittedStateDescriptor,
    transactions_hash: [u8; 32],
    rewards_hash: [u8; 32],
) -> [u8; 32] {
    use tiny_keccak::{Hasher, Keccak};

    let mut hasher = Keccak::v256();
    hasher.update(b"rustaxa-final-chain-concrete-execution-plan-v1");
    hasher.update(&request_id);
    hasher.update(&period.as_u64().to_be_bytes());
    hasher.update(&prior_state.period.as_u64().to_be_bytes());
    hasher.update(&prior_state.state_root);
    hasher.update(&transactions_hash);
    hasher.update(&rewards_hash);
    let mut hash = [0; 32];
    hasher.finalize(&mut hash);
    hash
}
