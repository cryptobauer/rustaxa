//! Defines the readiness, eligibility, and VRF boundary inputs and results.

use super::*;

/// DAG proposer eligibility decision.
///
/// The action/reason pair uses the `DAG_PROPOSER_*` constants. Vote counts are populated when the proposer reaches a
/// denominator-related decision or can continue to VDF probing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DagProposerEligibilityDecision {
    pub action: u8,
    pub reason_code: u32,
    pub vote_count: u64,
    pub max_vote_count: u64,
}

/// Pool, period and eligibility observations before the VRF request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagProposerPreVdfAttemptInput {
    pub transaction_pool_size: u64,
    pub non_finalized_transaction_count: u64,
    pub max_non_finalized_transactions: u64,
    pub proposal_period_found: bool,
    pub proposal_period: u64,
    pub proposal_level: u64,
    pub last_finalized_period: u64,
    pub dag_expiry_level_limit: u64,
    pub wallet_vrf_public_key: [u8; 32],
    pub authorization_facts: DagDposAuthorizationFacts,
}

/// Only a decision to continue supplies the vote counts for the VRF probe.
/// An old proposal can still proceed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DagProposerPreVdfAttemptPlan {
    pub action: u8,
    pub reason_code: u32,
    pub proposal_period: u64,
    pub proposal_level: u64,
    pub last_finalized_period: u64,
    pub old_proposal: bool,
    pub vote_count: u64,
    pub max_vote_count: u64,
}

/// Proposal pressure and retry state after the VRF probe and before packing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagProposerPostVdfAttemptInput {
    pub frontier: DagProposerFrontierFacts,
    pub vdf_difficulty: u16,
    pub difficulty_min: u16,
    pub difficulty_stale: u16,
    pub max_non_finalized_dag_blocks: u64,
    pub max_non_finalized_dag_blocks_low_difficulty: u64,
    pub last_propose_level: u64,
    pub retry_count: u64,
    pub max_retry_count: u64,
    pub proposal_period: u64,
    pub proposal_weight_limit: u64,
    pub total_transaction_shards: u16,
    pub node_transaction_shard: u16,
    pub shard_period_interval: u64,
}

/// Apply the retry fields only when `retry_state_updated` is true.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagProposerPostVdfAttemptPlan {
    pub action: u8,
    pub reason_code: u32,
    pub proposal_level: u64,
    pub vdf_stale: bool,
    pub retry_state_updated: bool,
    pub next_last_propose_level: u64,
    pub next_retry_count: u64,
    pub proposal_period: u64,
    pub proposal_weight_limit: u64,
    pub total_transaction_shards: u16,
    pub node_transaction_shard: u16,
    pub shard_period_interval: u64,
}

/// Test-only aggregate for exercising the split proposer preparation and VRF
/// completion functions with a deterministic fixture key.
#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DagProposerAttemptInput {
    pub transaction_pool_size: u64,
    pub non_finalized_transaction_count: u64,
    pub max_non_finalized_transactions: u64,
    pub frontier: DagProposerFrontierFacts,
    pub proposal_period_found: bool,
    pub proposal_period: u64,
    pub last_finalized_period: u64,
    pub dag_expiry_level_limit: u64,
    pub period_block_hash_found: bool,
    pub period_block_hash: H256,
    pub wallet_vrf_public_key: [u8; 32],
    pub(super) test_vrf_secret: [u8; 64],
    pub authorization_facts: DagDposAuthorizationFacts,
    pub sortition_params: crate::sortition::SortitionParams,
    pub max_non_finalized_dag_blocks: u64,
    pub max_non_finalized_dag_blocks_low_difficulty: u64,
    pub last_propose_level: u64,
    pub retry_count: u64,
    pub max_retry_count: u64,
    pub proposal_weight_limit: u64,
    pub total_transaction_shards: u16,
    pub node_transaction_shard: u16,
    pub shard_period_interval: u64,
}

/// Key-custody-safe proposer preparation facts.
///
/// This is the native application path: it selects the exact VRF message and
/// deterministic prechecks without receiving a secret key or trusting a host
/// VRF output. The returned plan is completed only by
/// [`complete_dag_proposer_attempt_vrf`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagProposerAttemptPreparationInput {
    pub transaction_pool_size: u64,
    pub non_finalized_transaction_count: u64,
    pub max_non_finalized_transactions: u64,
    pub frontier: DagProposerFrontierFacts,
    pub proposal_period_found: bool,
    pub proposal_period: u64,
    pub last_finalized_period: u64,
    pub dag_expiry_level_limit: u64,
    pub period_block_hash_found: bool,
    pub period_block_hash: H256,
    pub wallet_vrf_public_key: [u8; 32],
    pub authorization_facts: DagDposAuthorizationFacts,
    pub last_propose_level: u64,
    pub retry_count: u64,
    pub proposal_weight_limit: u64,
    pub total_transaction_shards: u16,
    pub node_transaction_shard: u16,
    pub shard_period_interval: u64,
}

/// Deterministic facts retained while an external key-custody VRF proof runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagProposerAttemptVrfCompletionInput {
    pub prepared: DagProposerAttemptPlan,
    pub frontier: DagProposerFrontierFacts,
    pub vrf_output: [u8; 64],
    pub sortition_params: crate::sortition::SortitionParams,
    pub max_non_finalized_dag_blocks: u64,
    pub max_non_finalized_dag_blocks_low_difficulty: u64,
    pub last_propose_level: u64,
    pub retry_count: u64,
    pub max_retry_count: u64,
}

/// Only a decision to continue permits packing. The reason code identifies
/// a skip or retry. Invalid proof or sortition inputs can return errors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagProposerAttemptPlan {
    pub action: u8,
    pub reason_code: u32,
    pub frontier: DagFrontier,
    pub anchor: H256,
    pub proposal_level: u64,
    pub proposal_period_found: bool,
    pub proposal_period: u64,
    pub last_finalized_period: u64,
    pub period_block_hash_found: bool,
    pub period_block_hash: H256,
    pub vrf_input: Vec<u8>,
    pub vote_count: u64,
    pub max_vote_count: u64,
    pub vdf_difficulty: u16,
    pub vdf_stale: bool,
    pub old_proposal: bool,
    pub update_retry_state: bool,
    pub next_last_propose_level: u64,
    pub next_retry_count: u64,
    pub proposal_weight_limit: u64,
    pub total_transaction_shards: u16,
    pub node_transaction_shard: u16,
    pub shard_period_interval: u64,
}
