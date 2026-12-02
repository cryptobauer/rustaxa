//! Rust-owned TransactionManager storage operations.
//!
//! TransactionManager planners decide which hashes and payloads are accepted.
//! This module owns the storage write groups for those accepted decisions over
//! `rustaxa-storage`, so production routing does not depend on bridge-owned
//! batches or C++ storage orchestration.

use anyhow::{Context, Result};
use ethereum_types::H256;
use rustaxa_storage::{StatusField, Storage, StorageWriteBatch, StoredTransactionLocation};

/// Stored transaction lookup missed every storage source.
pub const STORED_TRANSACTION_SOURCE_MISSING: u8 = 0;
/// Stored transaction lookup found a pending non-finalized payload.
pub const STORED_TRANSACTION_SOURCE_PENDING: u8 = 1;
/// Stored transaction lookup found a finalized regular transaction payload.
pub const STORED_TRANSACTION_SOURCE_FINALIZED_REGULAR: u8 = 2;
/// Stored transaction lookup found a finalized system transaction payload.
pub const STORED_TRANSACTION_SOURCE_FINALIZED_SYSTEM: u8 = 3;

/// Non-finalized transaction payload accepted by TransactionManager planning.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct NonFinalizedTransactionStoragePayload {
    /// Canonical transaction hash used as the pending transaction key.
    pub hash: H256,
    /// Canonical transaction RLP payload to store while non-finalized.
    pub trx_rlp: Vec<u8>,
}

/// Ordered transaction hash request for storage-backed TransactionManager lookups.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct StoredTransactionLookupRequest {
    /// Caller-owned index echoed back so C++ can preserve request identity.
    pub input_index: u64,
    /// Canonical transaction hash to resolve from pending or finalized storage.
    pub hash: H256,
}

/// Storage-backed TransactionManager lookup result.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct StoredTransactionLookup {
    /// Caller-owned index from the request.
    pub input_index: u64,
    /// Canonical transaction hash that was requested.
    pub hash: H256,
    /// True when `tx_rlp` was loaded from one of the storage sources.
    pub found: bool,
    /// One of the `STORED_TRANSACTION_SOURCE_*` constants.
    pub source: u8,
    /// Canonical transaction RLP payload, or empty when `found` is false.
    pub tx_rlp: Vec<u8>,
}

/// Stored non-finalized transaction row used by TransactionManager restart recovery.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct NonFinalizedTransactionRecoveryEntry {
    /// Hash from the persisted non-finalized transaction key.
    pub hash: H256,
    /// True when the same hash is already indexed as finalized.
    pub finalized: bool,
    /// Canonical transaction RLP payload stored under the non-finalized key.
    pub trx_rlp: Vec<u8>,
}

/// Persists accepted non-finalized transactions and the target transaction count.
///
/// Inputs:
/// - `storage`: native Rust storage handle.
/// - `transactions`: accepted pending transaction payloads.
/// - `transaction_count`: absolute manager-owned `TrxCount` after accepting
///   the payloads.
///
/// Outputs:
/// - Commits one Rust-owned storage batch on success.
///
/// Invariants and edge behavior:
/// - Transaction payload writes and `TrxCount` update are atomic.
/// - Empty transaction lists still persist the supplied `TrxCount`, matching
///   existing bridge behavior for an explicit accepted-write call.
/// - Payload bytes are stored as supplied; decoding and EVM validation remain
///   outside this storage boundary.
pub fn save_non_finalized_transactions(
    storage: &Storage,
    transactions: Vec<NonFinalizedTransactionStoragePayload>,
    transaction_count: u64,
) -> Result<()> {
    let mut batch = storage.create_write_batch();

    append_non_finalized_transactions_to_batch(
        storage,
        &mut batch,
        transactions,
        transaction_count,
    )?;

    storage
        .commit_write_batch_with_sync(batch, false)
        .context("NON_FINALIZED_TRANSACTION_BATCH_COMMIT")
}

/// Appends accepted non-finalized transactions and the authoritative count to
/// a caller-owned Rust storage batch without committing it.
///
/// The caller controls the larger atomic write group. Dropping the batch leaves
/// storage unchanged; a later successful commit publishes every appended row.
pub fn append_non_finalized_transactions_to_batch(
    storage: &Storage,
    batch: &mut StorageWriteBatch,
    transactions: Vec<NonFinalizedTransactionStoragePayload>,
    transaction_count: u64,
) -> Result<()> {
    for transaction in transactions {
        storage
            .transaction()
            .write_in_batch(batch, transaction.hash, &transaction.trx_rlp)
            .context("NON_FINALIZED_TRANSACTION_BATCH_PUT")?;
    }

    storage
        .metadata()
        .write_status_field_in_batch(batch, StatusField::TrxCount as u8, transaction_count)
        .context("NON_FINALIZED_TRANSACTION_COUNT_WRITE")
}

/// Persists the manager-owned finalized transaction count.
///
/// Inputs:
/// - `storage`: native Rust storage handle.
/// - `transaction_count`: target `TrxCount` after finalized-status planning.
///
/// Outputs:
/// - Commits the status write through `rustaxa-storage`.
///
/// Invariants and edge behavior:
/// - This function intentionally owns only the storage row; live sidecar
///   recently-finalized/non-finalized transitions are still executed by the
///   TransactionManager runtime after this write succeeds.
pub fn save_transaction_count(storage: &Storage, transaction_count: u64) -> Result<()> {
    storage
        .metadata()
        .write_status_field(StatusField::TrxCount as u8, transaction_count)
        .context("TRANSACTION_MANAGER_COUNT_WRITE")
}

/// Removes non-finalized transaction payload rows for explicit hashes.
///
/// Inputs:
/// - `storage`: native Rust storage handle.
/// - `hashes`: transaction hashes whose pending payload rows should be removed.
///
/// Outputs:
/// - Commits one Rust-owned batch deleting the supplied pending transaction keys.
///
/// Invariants and edge behavior:
/// - This does not update `TrxCount`; callers own any associated live counter
///   semantics.
/// - Missing rows are treated as no-op deletes, matching legacy storage batch
///   behavior.
/// - An empty hash list is a no-op and does not create or commit a batch.
pub fn remove_non_finalized_transactions(storage: &Storage, hashes: Vec<H256>) -> Result<()> {
    if hashes.is_empty() {
        return Ok(());
    }

    let mut batch = storage.create_write_batch();
    for hash in hashes {
        storage
            .transaction()
            .remove_in_batch(&mut batch, hash)
            .context("NON_FINALIZED_TRANSACTION_BATCH_DELETE")?;
    }
    storage
        .commit_write_batch_with_sync(batch, false)
        .context("NON_FINALIZED_TRANSACTION_DELETE_BATCH_COMMIT")
}

/// Returns whether a transaction hash is indexed as finalized.
///
/// Inputs:
/// - `storage`: native Rust storage handle.
/// - `hash`: canonical transaction hash to check.
///
/// Outputs:
/// - `true` when the finalized transaction-location index contains the hash.
///
/// Invariants and edge behavior:
/// - This is a storage fact lookup only; recent-finalized sidecars and
///   account-nonce gates are supplied by the TransactionManager runtime
///   boundary.
/// - Storage backend errors are returned with TransactionManager context.
pub fn transaction_finalized(storage: &Storage, hash: H256) -> Result<bool> {
    storage
        .transaction()
        .finalized(hash)
        .context("TRANSACTION_MANAGER_FINALIZED_LOOKUP")
}

/// Resolves pending and finalized transaction payloads from Rust storage.
///
/// Inputs:
/// - `storage`: native Rust storage handle.
/// - `requests`: ordered transaction hash requests with caller indexes.
///
/// Outputs:
/// - One lookup result per request, preserving request order.
/// - Missing hashes are represented with `found = false`, source `MISSING`,
///   and empty RLP bytes.
///
/// Invariants and edge behavior:
/// - Pending non-finalized payloads take precedence over finalized locations,
///   matching the legacy TransactionManager lookup order.
/// - Finalized regular transaction payloads are resolved through period data
///   position; finalized system payloads are resolved through the system
///   transaction column.
/// - Malformed location RLP or period-data RLP returns an error with a stable
///   TransactionManager context label.
pub fn load_stored_transactions(
    storage: &Storage,
    requests: Vec<StoredTransactionLookupRequest>,
) -> Result<Vec<StoredTransactionLookup>> {
    requests
        .into_iter()
        .map(|request| load_stored_transaction(storage, request).map(|(lookup, _)| lookup))
        .collect()
}

/// Adds the finalized location when the payload lookup had to read the index.
/// A pending payload takes precedence and skips the location read.
pub(crate) fn load_stored_transaction(
    storage: &Storage,
    request: StoredTransactionLookupRequest,
) -> Result<(StoredTransactionLookup, Option<StoredTransactionLocation>)> {
    let transaction = storage.transaction();
    let mut location = None;
    let (tx_rlp, source) = if let Some(tx_rlp) = transaction
        .rlp(request.hash)
        .context("TRANSACTION_MANAGER_STORED_LOOKUP_PENDING")?
    {
        (Some(tx_rlp), STORED_TRANSACTION_SOURCE_PENDING)
    } else if let Some(location_rlp) = transaction
        .location_rlp(request.hash)
        .context("TRANSACTION_MANAGER_STORED_LOOKUP_LOCATION")?
    {
        let decoded = decode_location(&location_rlp, "TRANSACTION_MANAGER_STORED_LOOKUP_LOCATION")?;
        let StoredTransactionLocation {
            period,
            position,
            is_system,
        } = decoded;
        location = Some(decoded);
        let tx_rlp = if is_system {
            transaction
                .system_rlp(request.hash)
                .context("TRANSACTION_MANAGER_STORED_LOOKUP_SYSTEM")?
                .map(|tx_rlp| (tx_rlp, STORED_TRANSACTION_SOURCE_FINALIZED_SYSTEM))
        } else {
            transaction
                .by_period_position_rlp(period, position)
                .context("TRANSACTION_MANAGER_STORED_LOOKUP_FINALIZED")?
                .map(|tx_rlp| (tx_rlp, STORED_TRANSACTION_SOURCE_FINALIZED_REGULAR))
        };

        match tx_rlp {
            Some((tx_rlp, source)) => (Some(tx_rlp), source),
            None => (None, STORED_TRANSACTION_SOURCE_MISSING),
        }
    } else {
        (None, STORED_TRANSACTION_SOURCE_MISSING)
    };

    Ok((
        StoredTransactionLookup {
            input_index: request.input_index,
            hash: request.hash,
            found: tx_rlp.is_some(),
            source,
            tx_rlp: tx_rlp.unwrap_or_default(),
        },
        location,
    ))
}

/// Preserves each caller's error label for the first invalid field.
pub(crate) fn decode_location(
    bytes: &[u8],
    context: &'static str,
) -> Result<StoredTransactionLocation> {
    StoredTransactionLocation::decode(bytes).map_err(|error| {
        let label = format!("{context}_{}", error.field);
        anyhow::Error::new(error.source).context(label)
    })
}

/// Loads non-finalized restart rows and removes stale finalized duplicates.
///
/// Inputs:
/// - `storage`: native Rust storage handle.
///
/// Outputs:
/// - Returns every non-finalized row as a hash/RLP pair with a finalized
///   classification.
/// - If stale rows are found, commits one Rust-owned batch deleting those
///   non-finalized transaction keys before returning.
///
/// Invariants and edge behavior:
/// - Storage iteration order is preserved in the returned entries.
/// - The finalized flag is derived from the finalized transaction index, not
///   from C++ sidecars.
/// - Malformed non-finalized keys and storage errors are reported without
///   partially rebuilding live TransactionManager sidecars.
pub fn load_non_finalized_recovery_entries(
    storage: &Storage,
) -> Result<Vec<NonFinalizedTransactionRecoveryEntry>> {
    non_finalized_recovery_entries(storage, true)
}

pub(crate) fn read_non_finalized_recovery_entries(
    storage: &Storage,
) -> Result<Vec<NonFinalizedTransactionRecoveryEntry>> {
    non_finalized_recovery_entries(storage, false)
}

fn non_finalized_recovery_entries(
    storage: &Storage,
    clean_stale: bool,
) -> Result<Vec<NonFinalizedTransactionRecoveryEntry>> {
    let transaction = storage.transaction();
    let non_finalized = transaction
        .all_nonfinalized_with_hash()
        .context("TRANSACTION_MANAGER_NON_FINALIZED_RECOVERY_SCAN")?;
    let mut out = Vec::with_capacity(non_finalized.len());
    let mut stale_hashes = Vec::new();

    for (hash, tx_rlp) in non_finalized {
        let finalized = transaction
            .finalized(hash)
            .context("TRANSACTION_MANAGER_NON_FINALIZED_RECOVERY_FINALIZED_LOOKUP")?;
        if finalized {
            stale_hashes.push(hash);
        }

        out.push(NonFinalizedTransactionRecoveryEntry {
            hash,
            finalized,
            trx_rlp: tx_rlp,
        });
    }

    if clean_stale && !stale_hashes.is_empty() {
        let mut batch = storage.create_write_batch();
        for hash in stale_hashes {
            storage
                .transaction()
                .remove_in_batch(&mut batch, hash)
                .context("TRANSACTION_MANAGER_NON_FINALIZED_RECOVERY_STALE_DELETE")?;
        }
        storage
            .commit_write_batch_with_sync(batch, false)
            .context("TRANSACTION_MANAGER_NON_FINALIZED_RECOVERY_STALE_COMMIT")?;
    }

    Ok(out)
}

#[cfg(test)]
mod tests;
