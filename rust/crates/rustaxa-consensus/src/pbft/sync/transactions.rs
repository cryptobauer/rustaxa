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
    /// Stable bridge code used by CXX callers.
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

/// Transaction references extracted from synced PBFT period data.
///
/// C++ still owns live `DagBlock` and `Transaction` objects while PBFT sync is
/// being migrated. This side-effect-free fact lets Rust own the deterministic
/// set-difference rule for deciding which DAG-referenced transaction hashes
/// must be checked against finalized transaction storage.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftSyncTransactionQueryFact {
    /// Transaction hashes referenced by finalized DAG blocks in period-data order.
    pub dag_transaction_hashes: Vec<H256>,
    /// Transaction hashes supplied in the period data transaction list.
    pub period_data_transaction_hashes: Vec<H256>,
}

/// Rust-planned transaction lookup work for PBFT sync admission.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftSyncTransactionQueryPlan {
    /// Unique DAG-referenced hashes that are absent from the supplied period
    /// data transactions. C++ should query finalized transaction storage for
    /// these hashes and pass non-finalized misses back into the admission fact.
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

/// Plans transaction-finalization lookups for synced PBFT period data.
///
/// The output preserves first-seen DAG transaction order and removes duplicate
/// DAG references. Hashes already supplied in the period data transaction list
/// are skipped. This mirrors the legacy sync check while moving the
/// deterministic set-difference rule out of the C++ shim.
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
