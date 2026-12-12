//! Plans finalized transaction lookups and preserves non-fatal sync warnings.

use ethereum_types::H256;
use std::collections::HashSet;

/// Non-fatal transaction warning classification.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftSyncTransactionWarningKind {
    /// A DAG-referenced transaction was not supplied and was not known finalized.
    MissingTransaction,
    /// A supplied period-data transaction was already finalized locally.
    FinalizedTransaction,
}

impl PbftSyncTransactionWarningKind {
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::MissingTransaction => 1,
            Self::FinalizedTransaction => 2,
        }
    }
}

/// Warning entry returned with an otherwise accepted plan.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftSyncTransactionWarning {
    /// Transaction hash associated with this warning.
    pub hash: H256,
    /// Warning classification.
    pub kind: PbftSyncTransactionWarningKind,
}

/// Compares DAG references with transactions supplied in the same period.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftSyncTransactionQueryFact {
    /// Transaction hashes referenced by finalized DAG blocks in period-data order.
    pub dag_transaction_hashes: Vec<H256>,
    /// Transaction hashes supplied in the period data transaction list.
    pub period_data_transaction_hashes: Vec<H256>,
}

/// Transactions that require a finalized storage lookup.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftSyncTransactionQueryPlan {
    /// Check these missing hashes against finalized storage before reporting missing
    /// transactions.
    pub finalized_lookup_hashes: Vec<H256>,
}

pub(super) fn warn_transactions(
    hash_list: Vec<H256>,
    kind: PbftSyncTransactionWarningKind,
) -> Vec<PbftSyncTransactionWarning> {
    hash_list
        .into_iter()
        .map(|hash| PbftSyncTransactionWarning { hash, kind })
        .collect()
}

/// Returns DAG references absent from the transaction list in first-seen order. Each hash
/// requires at most one lookup.
pub fn plan_pbft_sync_transaction_query(
    fact: PbftSyncTransactionQueryFact,
) -> PbftSyncTransactionQueryPlan {
    let supplied_transactions = fact
        .period_data_transaction_hashes
        .into_iter()
        .collect::<HashSet<_>>();
    let mut seen_dag_transactions = HashSet::new();
    let mut finalized_lookup_hashes = Vec::new();

    for hash in fact.dag_transaction_hashes {
        if !seen_dag_transactions.insert(hash) {
            continue;
        }
        if supplied_transactions.contains(&hash) {
            continue;
        }
        finalized_lookup_hashes.push(hash);
    }

    PbftSyncTransactionQueryPlan {
        finalized_lookup_hashes,
    }
}
