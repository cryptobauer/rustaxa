//! Defines the verifier session, request identity, and executor facts.

use super::*;

/// Next deterministic external boundary requested by a verification cursor.
#[derive(Clone)]
pub enum DagVerifyBlockSessionAction {
    TransactionQuery(Vec<H256>),
    AuthorizationFacts,
    VdfSortition {
        vote_count: u64,
        max_vote_count: u64,
        vrf_public_key: [u8; 32],
    },
    Gas,
    Complete,
}

/// Ordered native cursor for one DAG block verification call.
pub struct DagVerifyBlockSession {
    pub cursor_id: u64,
    pub fingerprint: [u8; 32],
    pub generation: u64,
    pub action: DagVerifyBlockSessionAction,
    pub tips: Vec<H256>,
    pub proposal_period: u64,
    pub block_rlp: Vec<u8>,
    pub expected_transactions: u64,
    pub reject_code: u32,
    pub sender_eligible_vote_count: u64,
    pub vdf_sortition_max_vote_count: u64,
    pub eligibility_status: u8,
    pub error_code: String,
}

#[derive(Clone, Debug)]
pub struct DagVerifyBlockSessionInput {
    pub block_hash: [u8; 32],
    pub block_level: u64,
    pub pivot: [u8; 32],
    pub tips: Vec<H256>,
    pub block_transaction_hashes: Vec<H256>,
    pub supplied_transaction_hashes: Vec<H256>,
    pub block_rlp: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct DagVerifyBlockSessionStep {
    pub cursor_id: u64,
    pub status: u8,
    pub action: u8,
    pub complete: bool,
    pub proposal_period: u64,
    pub vote_count: u64,
    pub max_vote_count: u64,
    pub reject_code: u32,
    pub error_code: String,
}

#[derive(Clone)]
pub struct DagVerifyBlockTransactionQuery {
    pub cursor_id: u64,
    pub proposal_period: u64,
    pub hashes: Vec<H256>,
    pub expected_transactions: u64,
}

#[derive(Clone)]
pub(crate) struct DagVerifyBlockAuthorizationSnapshot {
    pub cursor_id: u64,
    pub fingerprint: [u8; 32],
    pub generation: u64,
    pub proposal_period: u64,
    pub block_rlp: Vec<u8>,
}

pub(crate) enum DagVerifyBlockAuthorizationPreparation {
    Snapshot(DagVerifyBlockAuthorizationSnapshot),
    Step(DagVerifyBlockSessionStep),
}

#[derive(Clone)]
pub struct DagVerifyBlockVdfSnapshot {
    pub cursor_id: u64,
    pub fingerprint: [u8; 32],
    pub generation: u64,
    pub proposal_period: u64,
    pub vote_count: u64,
    pub max_vote_count: u64,
    pub vrf_public_key: [u8; 32],
}

#[derive(Clone)]
pub struct DagVerifyBlockGasReport {
    pub block_gas_estimation: u64,
    pub estimated_transactions_weight: u64,
    pub dag_gas_limit: u64,
    pub pbft_gas_limit: u64,
}
