//! Plans DAG persistence and finalized transaction filtering from cache and storage facts.

use super::*;

/// Nonce and cache observations for one transaction in DAG block order.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DagTransactionSaveFact {
    /// Position in the input transaction list.
    pub input_index: u64,
    /// Canonical transaction hash.
    pub hash: H256,
    /// Raw non-finalized transaction payload to persist when accepted.
    pub trx_rlp: Vec<u8>,
    /// Nonce from the transaction envelope.
    pub transaction_nonce: U256,
    /// Nonce from the sender account.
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

/// Cache membership before applying the finalized period.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FinalizedTransactionStatusFact {
    /// Position in the period's transaction list.
    pub input_index: u64,
    /// Canonical transaction hash.
    pub hash: H256,
    /// True when the transaction is currently still tracked in non-finalized DAG state.
    pub in_non_finalized_cache: bool,
}

/// The original index identifies the transaction payload for this action.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FinalizedTransactionStatusAction {
    /// Position in the original input.
    pub input_index: u64,
    /// Canonical transaction hash.
    pub hash: H256,
    /// Whether the plan requests removal from the non-finalized cache.
    pub removed_non_finalized: bool,
}

/// One action per input in period order, including repeated hashes.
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

/// Cache membership before the finalized index lookup.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FinalizedTransactionFilterFact {
    /// Position in the input hash list.
    pub input_index: u64,
    /// Canonical transaction hash.
    pub hash: H256,
    /// Whether the recent finalization cache contains the hash.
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

/// Nonces and cache membership for the finalized transaction check.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VerifyNotFinalizedTransactionFact {
    /// Position in the input transaction list.
    pub input_index: u64,
    /// Canonical transaction hash.
    pub hash: H256,
    /// Nonce from the transaction envelope.
    pub transaction_nonce: U256,
    /// Nonce from the sender account.
    pub sender_account_nonce: U256,
    /// Whether the recent finalization cache contains the hash.
    pub in_recently_finalized_cache: bool,
}

/// First finalized transaction observed while verifying a candidate transaction list.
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

/// Skip cached hashes and duplicates. For each remaining hash, check
/// storage only when the account nonce has reached the transaction nonce.
/// Count each accepted transaction once and reject counter overflow.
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

/// Plans the transaction count and cache changes for one finalized period.
/// Reject zero hashes and count only transactions absent from the DAG
/// cache. The caller supplies period order and applies the requested
/// cache eviction and periodic queue purge after persistence.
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

/// Keep the original positions of unfinalized transactions. Consult storage
/// for every hash absent from the recent finalization cache.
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

/// Stop at the first finalized transaction. A cache hit is sufficient.
/// On a miss, check storage only if the account nonce has reached the
/// transaction nonce.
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
