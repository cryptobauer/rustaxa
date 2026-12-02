//! Prepares and applies counter and retained transaction cleanup on DAG finalization.

use super::*;

/// Finalization fact for one transaction referenced by expired DAG blocks.
///
/// Inputs:
/// - `hash`: transaction hash candidate collected from an expired DAG block.
/// - `finalized`: true when storage already has a finalized location for the
///   transaction, in which case it must not be removed from non-finalized
///   transaction state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DagExpiredTransactionFact {
    pub hash: H256,
    pub finalized: bool,
}

/// Transaction cleanup plan for expired DAG block finalization.
///
/// `remove_hashes` contains unique transaction hashes that were referenced by
/// expired DAG blocks, are not finalized, and are no longer referenced by any
/// remaining non-finalized DAG block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagExpiredTransactionCleanupPlan {
    pub remove_hashes: Vec<H256>,
}

/// Storage-backed expired DAG transaction cleanup payload.
///
/// `expired_transaction_facts` records the transaction references discovered in
/// expired DAG blocks together with finalized-index facts. `remove_hashes`
/// contains the planned non-finalized transaction rows to delete.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagExpiredTransactionCleanupStoragePayload {
    pub expired_transaction_facts: Vec<DagExpiredTransactionFact>,
    pub remove_hashes: Vec<H256>,
}

/// Storage facts required to update finalized DAG counters.
///
/// `hash` is the finalized DAG block hash, `level` is its persisted DAG level,
/// and `tips_count` is the persisted number of tips used for legacy edge-count
/// parity. These facts are loaded from `rustaxa-storage` so the bridge does not
/// derive counter writes from C++ storage state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DagFinalizedCounterUpdate {
    pub hash: H256,
    pub level: u64,
    pub tips_count: u64,
}

/// Storage-backed cleanup payload for one finalized DAG order transition.
///
/// `counter_updates` are finalized counter/index facts loaded from storage,
/// `expired_hashes` are non-finalized DAG payload rows to delete, and
/// `remove_transaction_hashes` are non-finalized transaction payload rows to
/// delete after finalized/retained references have been considered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagManagerFinalizationCleanupStoragePayload {
    pub counter_updates: Vec<DagFinalizedCounterUpdate>,
    pub expired_hashes: Vec<H256>,
    pub remove_transaction_hashes: Vec<H256>,
}

/// Plans non-finalized transaction removals after expired DAG block cleanup.
///
/// Inputs:
/// - `expired_candidates`: transaction facts collected from expired DAG blocks
///   in deterministic block/transaction order. `finalized == true` marks
///   transaction candidates that must not be removed.
/// - `retained_transaction_refs`: transaction hashes still referenced by
///   remaining non-finalized DAG blocks.
///
/// Output:
/// - unique transaction hashes to remove, preserving first expired-candidate
///   order, excluding finalized transactions and retained references.
pub fn plan_expired_transaction_cleanup(
    expired_candidates: &[DagExpiredTransactionFact],
    retained_transaction_refs: &[H256],
) -> DagExpiredTransactionCleanupPlan {
    let finalized = expired_candidates
        .iter()
        .filter(|candidate| candidate.finalized)
        .map(|candidate| candidate.hash)
        .collect::<BTreeSet<_>>();
    let retained = retained_transaction_refs
        .iter()
        .copied()
        .collect::<BTreeSet<_>>();
    let mut seen = BTreeSet::new();
    let mut remove_hashes = Vec::new();
    for candidate in expired_candidates {
        if finalized.contains(&candidate.hash) || retained.contains(&candidate.hash) {
            continue;
        }
        if seen.insert(candidate.hash) {
            remove_hashes.push(candidate.hash);
        }
    }
    DagExpiredTransactionCleanupPlan { remove_hashes }
}

/// Collects expired DAG transaction cleanup facts directly from Rust storage.
///
/// Inputs:
/// - `storage`: native Rust storage handle.
/// - `expired_hashes`: non-finalized DAG block hashes removed by a finalization
///   transition.
/// - `remaining_hashes`: non-finalized DAG block hashes retained after the
///   transition.
///
/// Outputs:
/// - Transaction facts from expired blocks in block/transaction order, with
///   finalized membership sourced from `rustaxa-storage`.
/// - The deterministic cleanup plan for non-finalized transaction rows that are
///   not finalized and no longer referenced by retained blocks.
///
/// Invariants and edge behavior:
/// - Missing expired or retained DAG block RLPs are explicit errors; callers
///   must not mutate live state when storage cannot supply the facts.
/// - Finalized transaction lookup is cached per hash for deterministic behavior
///   and to avoid repeated storage reads for duplicate transaction refs.
pub fn collect_expired_transaction_cleanup_from_storage(
    storage: &Storage,
    expired_hashes: &[H256],
    remaining_hashes: &[H256],
) -> Result<DagExpiredTransactionCleanupStoragePayload> {
    collect_expired_transaction_cleanup_for_finalization(
        storage,
        expired_hashes,
        remaining_hashes,
        &[],
    )
}

fn collect_expired_transaction_cleanup_for_finalization(
    storage: &Storage,
    expired_hashes: &[H256],
    remaining_hashes: &[H256],
    finalized_here: &[H256],
) -> Result<DagExpiredTransactionCleanupStoragePayload> {
    let finalized_here = finalized_here.iter().copied().collect::<BTreeSet<_>>();
    let mut finalized_cache = BTreeMap::new();
    let mut expired_candidates = Vec::new();
    let mut retained_transaction_hashes = Vec::new();

    for hash in expired_hashes {
        let block_rlp = storage
            .dag()
            .by_hash_rlp_optional(*hash)
            .context("DAG_STORAGE_EXPIRED_BLOCK_LOAD")?
            .with_context(|| format!("DAG_STORAGE_EXPIRED_BLOCK_MISSING: {hash:?}"))?;

        for trx_hash in dag_block_transaction_hashes(&block_rlp)
            .context("DAG_STORAGE_EXPIRED_BLOCK_TRANSACTIONS")?
        {
            let finalized = if finalized_here.contains(&trx_hash) {
                true
            } else if let Some(finalized) = finalized_cache.get(&trx_hash) {
                *finalized
            } else {
                let finalized = storage
                    .transaction()
                    .finalized(trx_hash)
                    .context("DAG_STORAGE_TRANSACTION_FINALIZED")?;
                finalized_cache.insert(trx_hash, finalized);
                finalized
            };

            expired_candidates.push(DagExpiredTransactionFact {
                hash: trx_hash,
                finalized,
            });
        }
    }

    for hash in remaining_hashes {
        let block_rlp = storage
            .dag()
            .by_hash_rlp_optional(*hash)
            .context("DAG_STORAGE_REMAINING_BLOCK_LOAD")?
            .with_context(|| format!("DAG_STORAGE_REMAINING_BLOCK_MISSING: {hash:?}"))?;

        retained_transaction_hashes.extend(
            dag_block_transaction_hashes(&block_rlp)
                .context("DAG_STORAGE_REMAINING_BLOCK_TRANSACTIONS")?,
        );
    }

    let DagExpiredTransactionCleanupPlan { remove_hashes } =
        plan_expired_transaction_cleanup(&expired_candidates, &retained_transaction_hashes);

    Ok(DagExpiredTransactionCleanupStoragePayload {
        expired_transaction_facts: expired_candidates,
        remove_hashes,
    })
}

/// Collects finalized DAG cleanup facts directly from Rust storage.
///
/// Inputs:
/// - `storage`: native Rust storage handle.
/// - `counter_update_hashes`: finalized-order hashes that need persistent DAG
///   counter/index updates because they were not already non-finalized.
/// - `expired_hashes`: non-finalized DAG payload rows removed by the transition.
/// - `remaining_hashes`: non-finalized DAG payload rows retained after the
///   transition.
///
/// Output:
/// - counter update facts loaded from persisted DAG block metadata.
/// - expired DAG hashes preserved in caller order.
/// - non-finalized transaction hashes that are safe to delete after finalized
///   and retained references are filtered.
///
/// Edge behavior:
/// - Missing counter-update blocks, expired blocks, or retained blocks are
///   explicit errors.
/// - No storage writes are performed; use
///   `apply_finalization_cleanup_from_storage` to commit the resulting batch.
pub fn collect_finalization_cleanup_from_storage(
    storage: &Storage,
    counter_update_hashes: &[H256],
    expired_hashes: &[H256],
    remaining_hashes: &[H256],
) -> Result<DagManagerFinalizationCleanupStoragePayload> {
    collect_finalization_cleanup_for_batch(
        storage,
        counter_update_hashes,
        expired_hashes,
        remaining_hashes,
        &[],
        |hash| {
            let block = storage
                .dag()
                .by_hash(hash)
                .with_context(|| format!("DAG_STORAGE_FINALIZATION_COUNTER_BLOCK: {hash:?}"))?;
            Ok((block.level, block.tips.len() as u64))
        },
    )
}

pub(crate) fn collect_finalization_cleanup_for_batch(
    storage: &Storage,
    counter_update_hashes: &[H256],
    expired_hashes: &[H256],
    remaining_hashes: &[H256],
    finalized_here: &[H256],
    counter_metadata: impl Fn(H256) -> Result<(u64, u64)>,
) -> Result<DagManagerFinalizationCleanupStoragePayload> {
    let mut counter_updates = Vec::with_capacity(counter_update_hashes.len());
    for hash in counter_update_hashes {
        let (level, tips_count) = counter_metadata(*hash)?;
        counter_updates.push(DagFinalizedCounterUpdate {
            hash: *hash,
            level,
            tips_count,
        });
    }

    let remove_transaction_hashes = if expired_hashes.is_empty() {
        Vec::new()
    } else {
        collect_expired_transaction_cleanup_for_finalization(
            storage,
            expired_hashes,
            remaining_hashes,
            finalized_here,
        )
        .context("DAG_STORAGE_FINALIZATION_TRANSACTION_CLEANUP")?
        .remove_hashes
    };

    Ok(DagManagerFinalizationCleanupStoragePayload {
        counter_updates,
        expired_hashes: expired_hashes.to_vec(),
        remove_transaction_hashes,
    })
}

/// Applies finalized DAG cleanup through one Rust-owned storage batch.
///
/// Inputs match `collect_finalization_cleanup_from_storage`.
///
/// Behavior:
/// - loads all cleanup facts from `rustaxa-storage`.
/// - commits counter/index updates, expired DAG deletes, and expired
///   non-finalized transaction deletes through `rustaxa-storage` in one batch.
/// - returns the committed cleanup payload so the C++ shim can perform
///   temporary live sidecar cleanup without deriving storage writes.
///
/// Edge behavior:
/// - If fact collection or the batch commit fails, no caller-owned live state
///   should be mutated.
pub fn apply_finalization_cleanup_from_storage(
    storage: &Storage,
    counter_update_hashes: &[H256],
    expired_hashes: &[H256],
    remaining_hashes: &[H256],
) -> Result<DagManagerFinalizationCleanupStoragePayload> {
    let payload = collect_finalization_cleanup_from_storage(
        storage,
        counter_update_hashes,
        expired_hashes,
        remaining_hashes,
    )?;
    let counter_updates = payload
        .counter_updates
        .iter()
        .map(|update| (update.hash, update.level, update.tips_count))
        .collect::<Vec<_>>();

    storage
        .dag()
        .apply_finalization_cleanup(
            &counter_updates,
            &payload.expired_hashes,
            &payload.remove_transaction_hashes,
        )
        .context("DAG_STORAGE_FINALIZATION_CLEANUP_APPLY")?;

    Ok(payload)
}
