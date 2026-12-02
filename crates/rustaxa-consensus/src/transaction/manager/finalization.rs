//! Plans DAG persistence and finalized transaction filtering from cache and storage facts.

use super::*;

/// One candidate transaction fact from a DAG block, supplied by the C++ caller.
///
/// The caller supplies sender/account nonce and live-cache facts because those
/// sources are not Rust-owned yet. Rust owns the nonce-gated finalized-storage
/// lookup by invoking the callback passed to [`plan_transactions_from_dag_block`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DagTransactionSaveFact {
    /// Original input position in the C++ `SharedTransactions` slice.
    pub input_index: u64,
    /// Canonical transaction hash.
    pub hash: H256,
    /// Raw non-finalized transaction payload to persist when accepted.
    pub trx_rlp: Vec<u8>,
    /// The transaction `nonce` declared by `Transaction::getNonce()`.
    pub transaction_nonce: U256,
    /// The sender account nonce fact, typically from `FinalChain::getAccount`.
    pub sender_account_nonce: U256,
    /// True when the transaction is already tracked in the non-finalized DAG cache.
    pub in_non_finalized_cache: bool,
    /// True when the transaction is already tracked in the recently-finalized cache.
    pub in_recently_finalized_cache: bool,
}

/// Persistent payload for one accepted DAG-block transaction.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DagTransactionSavePayload {
    /// Original input position of the accepted transaction.
    pub input_index: u64,
    /// Canonical transaction hash.
    pub hash: H256,
    /// Raw transaction RLP payload to persist in the non-finalized transaction column.
    pub trx_rlp: Vec<u8>,
}

/// Deterministic plan for one DAG block persistence sweep.
///
/// `accepted_transactions` is in first-accepted order and already de-duplicated by hash.
/// `target_transaction_count` is the manager-owned status counter value that should be
/// written as `StatusDbField::TrxCount` once persistence succeeds.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DagTransactionSavePlan {
    pub accepted_transactions: Vec<DagTransactionSavePayload>,
    pub target_transaction_count: u64,
}

/// C++-originated finalized transaction fact supplied to Rust planning.
///
/// The caller supplies live cache membership because Rust does not yet own live
/// `TransactionManager` sidecars. The fact contains no transaction payload and
/// is stable across the CXX bridge.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FinalizedTransactionStatusFact {
    /// Original input position in the C++ `PeriodData` transaction list.
    pub input_index: u64,
    /// Canonical transaction hash.
    pub hash: H256,
    /// True when the transaction is currently still tracked in non-finalized DAG state.
    pub in_non_finalized_cache: bool,
}

/// Deterministic action for one finalized transaction after planning.
///
/// C++ uses `input_index` to resolve the live `SharedTransaction` pointer while
/// Rust controls which hashes participate in finalized-status side effects.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FinalizedTransactionStatusAction {
    /// Original input position to map back to C++ live structures.
    pub input_index: u64,
    /// Canonical transaction hash.
    pub hash: H256,
    /// True when this finalized transaction was removed from the live non-finalized sidecar.
    pub removed_non_finalized: bool,
}

/// Deterministic finalized-transaction status plan.
///
/// `accepted_transactions` is emitted in input order with one entry per input,
/// matching legacy `TransactionManager::updateFinalizedTransactionsStatus`.
/// `target_transaction_count` increments the current counter only for
/// transactions that were not present in the non-finalized DAG cache.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FinalizedTransactionStatusPlan {
    pub accepted_transactions: Vec<FinalizedTransactionStatusAction>,
    pub target_transaction_count: u64,
    /// Some(stale_period) when `period > retention_window`, otherwise None.
    pub stale_period: Option<u64>,
    /// Legacy purge interval behavior: purge pending queue state every 100 periods.
    pub purge_transactions: bool,
}

/// Input for Rust-owned known-transaction admission decisions.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TransactionManagerKnownFact {
    /// Canonical transaction hash under test.
    pub hash: H256,
    /// True when the Rust-owned transaction queue known cache already contains the hash.
    pub queue_known: bool,
}

/// Input for finalized-transaction filtering decisions from legacy C++.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FinalizedTransactionFilterFact {
    /// Original input position in the C++ hash slice.
    pub input_index: u64,
    /// Canonical transaction hash.
    pub hash: H256,
    /// True when the hash is already known in `recently_finalized_transactions_`.
    pub in_recently_finalized_cache: bool,
}

/// One filter action emitted for non-finalized hashes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FinalizedTransactionFilterAction {
    /// Original input position.
    pub input_index: u64,
    /// Canonical transaction hash.
    pub hash: H256,
}

/// Plan for finalized filtering operations.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FinalizedTransactionFilterPlan {
    /// Hashes that are not considered finalized by cache/storage checks.
    pub not_finalized: Vec<FinalizedTransactionFilterAction>,
}

/// Input for verify-not-finalized decisions from legacy C++.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VerifyNotFinalizedTransactionFact {
    /// Original input position in the C++ transaction list.
    pub input_index: u64,
    /// Canonical transaction hash.
    pub hash: H256,
    /// Transaction nonce from `Transaction::getNonce()`.
    pub transaction_nonce: U256,
    /// Sender account nonce from `FinalChain::getAccount().nonce`.
    pub sender_account_nonce: U256,
    /// True when the hash is already known in `recently_finalized_transactions_`.
    pub in_recently_finalized_cache: bool,
}

/// First finalized transaction observed while verifying a candidate transaction list.
///
/// The planner preserves the original input index so the C++ shim can validate
/// the returned hash against its live `SharedTransaction` vector before logging.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VerifyNotFinalizedTransactionFailure {
    /// Original input position of the first finalized transaction.
    pub input_index: u64,
    /// Canonical hash of the first finalized transaction.
    pub hash: H256,
}

/// Plan returned for `verifyTransactionsNotFinalized`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VerifyNotFinalizedTransactionPlan {
    /// `Some` when a transaction is finalized; `None` means all inputs passed.
    pub finalized: Option<VerifyNotFinalizedTransactionFailure>,
}

/// Builds a deterministic save plan from C++-supplied DAG transaction facts.
///
/// Filtering preserves legacy behavior from `TransactionManager::saveTransactionsFromDagBlock`:
/// - skip entries already known in non-finalized/recently-finalized in-memory sets
/// - skip duplicates within the same DAG block by hash
/// - when sender account nonce >= transaction nonce, consult storage through the provided callback
/// - accept all others
///
/// The returned `target_transaction_count` is computed by incrementing the supplied
/// `current_transaction_count` for each accepted transaction and errors on overflow.
pub fn plan_transactions_from_dag_block<F>(
    facts: Vec<DagTransactionSaveFact>,
    current_transaction_count: u64,
    mut is_finalized: F,
) -> Result<DagTransactionSavePlan>
where
    F: FnMut(H256) -> Result<bool>,
{
    let mut accepted_transactions = Vec::new();
    let mut accepted_hashes = HashSet::with_capacity(facts.len());
    let mut target_transaction_count = current_transaction_count;

    for fact in facts {
        ensure!(!fact.hash.is_zero(), "DAG transaction hash cannot be zero");

        if fact.in_non_finalized_cache
            || fact.in_recently_finalized_cache
            || !accepted_hashes.insert(fact.hash)
        {
            continue;
        }

        if fact.sender_account_nonce >= fact.transaction_nonce && is_finalized(fact.hash)? {
            continue;
        }

        target_transaction_count = target_transaction_count.checked_add(1).context(
            "transaction count overflow while planning DAG block transaction persistence",
        )?;

        accepted_transactions.push(DagTransactionSavePayload {
            input_index: fact.input_index,
            hash: fact.hash,
            trx_rlp: fact.trx_rlp,
        });
    }

    Ok(DagTransactionSavePlan {
        accepted_transactions,
        target_transaction_count,
    })
}

/// Builds a deterministic finalized-transaction status plan from C++ facts.
///
/// Inputs:
/// - `facts`: finalized transaction hashes in legacy period-data order plus
///   live non-finalized-cache membership.
/// - `current_transaction_count`: manager-owned `TrxCount` before the period.
/// - `period`: finalized PBFT period.
/// - `retention_window`: recently-finalized cache retention in PBFT periods.
///
/// Behavior:
/// - rejects zero hashes as malformed bridge input.
/// - preserves one action per input without de-duplicating.
/// - increments `target_transaction_count` only when a finalized transaction is
///   not found in the non-finalized DAG cache.
/// - reports stale cache eviction when `period > retention_window`.
/// - reports periodic queue purge when `period` is divisible by 100.
pub fn plan_finalized_transactions_status(
    facts: Vec<FinalizedTransactionStatusFact>,
    current_transaction_count: u64,
    period: u64,
    retention_window: u64,
) -> Result<FinalizedTransactionStatusPlan> {
    let mut target_transaction_count = current_transaction_count;
    let mut accepted_transactions = Vec::with_capacity(facts.len());

    for fact in facts {
        ensure!(
            !fact.hash.is_zero(),
            "finalized transaction hash cannot be zero"
        );

        if !fact.in_non_finalized_cache {
            target_transaction_count = target_transaction_count
                .checked_add(1)
                .context("transaction count overflow while planning finalized status updates")?;
        }

        accepted_transactions.push(FinalizedTransactionStatusAction {
            input_index: fact.input_index,
            hash: fact.hash,
            removed_non_finalized: fact.in_non_finalized_cache,
        });
    }

    Ok(FinalizedTransactionStatusPlan {
        accepted_transactions,
        target_transaction_count,
        stale_period: if period > retention_window {
            Some(period - retention_window)
        } else {
            None
        },
        purge_transactions: period.is_multiple_of(100),
    })
}

/// Builds deterministic filtering inputs for `TransactionManager::excludeFinalizedTransactions`.
///
/// Facts already mark cache hits for `recently_finalized_transactions_`, so Rust only checks
/// storage-backed finalized status for remaining candidates.
pub fn plan_exclude_finalized_transactions<F>(
    facts: Vec<FinalizedTransactionFilterFact>,
    mut is_finalized: F,
) -> Result<FinalizedTransactionFilterPlan>
where
    F: FnMut(H256) -> Result<bool>,
{
    let mut not_finalized = Vec::new();

    for fact in facts {
        ensure!(
            !fact.hash.is_zero(),
            "finalized filtering transaction hash cannot be zero"
        );

        if fact.in_recently_finalized_cache {
            continue;
        }

        if is_finalized(fact.hash).context("storage finalized lookup failed while filtering")? {
            continue;
        }

        not_finalized.push(FinalizedTransactionFilterAction {
            input_index: fact.input_index,
            hash: fact.hash,
        });
    }

    Ok(FinalizedTransactionFilterPlan { not_finalized })
}

/// Builds deterministic short-circuit output for
/// `TransactionManager::verifyTransactionsNotFinalized`.
///
/// For each transaction it mirrors the legacy logic:
/// - immediate failure when present in `recently_finalized_transactions_`
/// - storage finalized lookup only when `sender_account_nonce >= transaction_nonce`
pub fn plan_verify_not_finalized_transactions<F>(
    facts: Vec<VerifyNotFinalizedTransactionFact>,
    mut is_finalized: F,
) -> Result<VerifyNotFinalizedTransactionPlan>
where
    F: FnMut(H256) -> Result<bool>,
{
    for fact in facts {
        ensure!(
            !fact.hash.is_zero(),
            "finalized verification transaction hash cannot be zero"
        );

        if fact.in_recently_finalized_cache {
            return Ok(VerifyNotFinalizedTransactionPlan {
                finalized: Some(VerifyNotFinalizedTransactionFailure {
                    input_index: fact.input_index,
                    hash: fact.hash,
                }),
            });
        }

        if fact.sender_account_nonce >= fact.transaction_nonce
            && is_finalized(fact.hash).context("storage finalized lookup failed while verifying")?
        {
            return Ok(VerifyNotFinalizedTransactionPlan {
                finalized: Some(VerifyNotFinalizedTransactionFailure {
                    input_index: fact.input_index,
                    hash: fact.hash,
                }),
            });
        }
    }

    Ok(VerifyNotFinalizedTransactionPlan { finalized: None })
}
