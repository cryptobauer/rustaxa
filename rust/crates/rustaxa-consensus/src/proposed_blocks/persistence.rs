//! Persist and restore proposed PBFT blocks.

use super::*;

/// Restores proposed PBFT block facts from native Rust storage.
///
/// Inputs:
/// - `storage`: native Rust storage handle.
///
/// Outputs:
/// - decoded proposed block entries in storage iteration order.
///
/// Invariants and edge behavior:
/// - Each stored RLP is decoded through the Rust PBFT block codec.
/// - The storage key must match the decoded canonical PBFT block hash.
/// - Corrupt RLP, iterator failure, or hash mismatch is returned before the
///   bridge mutates the in-memory proposed-block index.
pub fn restore_proposed_blocks_from_storage(
    storage: &Storage,
) -> Result<Vec<ProposedBlockStorageEntry>> {
    let mut restored = Vec::new();
    for item in storage.iter(Column::ProposedPbftBlocks) {
        let (key, block_rlp) = item.context("PROPOSED_BLOCKS_RESTORE_STORAGE_ITER")?;
        let stored_key = key.into_vec();
        let block_rlp = block_rlp.into_vec();
        let link = PbftBlockLink::try_from(SignedPbftBlockRlp::new(&block_rlp))
            .context("PROPOSED_BLOCKS_RESTORE_DECODE_BLOCK")?;
        if stored_key.as_slice() != link.block_hash.as_bytes() {
            return Err(anyhow!(
                "PROPOSED_BLOCKS_RESTORE_HASH_MISMATCH: stored key {:?} decoded hash {:?}",
                stored_key,
                link.block_hash
            ));
        }

        restored.push(ProposedBlockStorageEntry {
            period: link.period,
            block_hash: link.block_hash,
            pivot_hash: link.pivot_dag_block_hash,
            block_rlp,
        });
    }

    Ok(restored)
}

/// Persists one proposed PBFT block through native Rust storage.
///
/// Inputs:
/// - `storage`: native Rust storage handle.
/// - `expected_period`: period observed by the live C++ sidecar.
/// - `expected_hash`: block hash observed by the live C++ sidecar.
/// - `expected_pivot_hash`: pivot hash observed by the live C++ sidecar.
/// - `block_rlp`: canonical signed PBFT block bytes to persist.
///
/// Outputs:
/// - Decoded storage entry that should be inserted into the live
///   `ProposedBlocks` index after the storage write succeeds.
///
/// Invariants and edge behavior:
/// - The RLP must decode as a signed PBFT block link.
/// - Decoded period/hash/pivot must match the C++ sidecar facts supplied by
///   the caller; mismatches are rejected before storage mutation.
/// - Existing proposed-block rows are overwritten, matching the legacy
///   `DbStorage::saveProposedPbftBlock` put semantics.
pub fn save_proposed_block_storage(
    storage: &Storage,
    expected_period: u64,
    expected_hash: H256,
    expected_pivot_hash: H256,
    block_rlp: &[u8],
) -> Result<ProposedBlockStorageEntry> {
    let link = PbftBlockLink::try_from(SignedPbftBlockRlp::new(block_rlp))
        .context("PROPOSED_BLOCKS_SAVE_DECODE_BLOCK")?;
    if link.period != expected_period {
        return Err(anyhow!(
            "PROPOSED_BLOCKS_SAVE_PERIOD_MISMATCH: expected {}, decoded {}",
            expected_period,
            link.period
        ));
    }
    if link.block_hash != expected_hash {
        return Err(anyhow!(
            "PROPOSED_BLOCKS_SAVE_HASH_MISMATCH: expected {:?}, decoded {:?}",
            expected_hash,
            link.block_hash
        ));
    }
    if link.pivot_dag_block_hash != expected_pivot_hash {
        return Err(anyhow!(
            "PROPOSED_BLOCKS_SAVE_PIVOT_MISMATCH: expected {:?}, decoded {:?}",
            expected_pivot_hash,
            link.pivot_dag_block_hash
        ));
    }

    storage
        .pbft()
        .write_proposed(link.block_hash, block_rlp)
        .context("PROPOSED_BLOCKS_SAVE_STORAGE")?;

    Ok(ProposedBlockStorageEntry {
        period: link.period,
        block_hash: link.block_hash,
        pivot_hash: link.pivot_dag_block_hash,
        block_rlp: block_rlp.to_vec(),
    })
}

/// Deletes stale proposed PBFT block rows from native Rust storage.
///
/// Inputs:
/// - `storage`: native Rust storage handle.
/// - `removed`: deterministic stale period/hash groups produced by the
///   `ProposedBlocks` cleanup planner.
///
/// Outputs:
/// - Commits one Rust-owned delete batch when `removed` is non-empty.
///
/// Invariants and edge behavior:
/// - Empty cleanup candidates are a no-op and do not create a write batch.
/// - In-memory cleanup remains the caller's responsibility after this function
///   succeeds, preserving storage-first mutation ordering.
pub fn cleanup_proposed_blocks_storage(
    storage: &Storage,
    removed: &[ProposedBlockPeriodHashes],
) -> Result<()> {
    if removed.is_empty() {
        return Ok(());
    }

    let mut batch = storage.create_write_batch();
    append_proposed_blocks_cleanup_to_batch(storage, &mut batch, removed)?;
    storage
        .commit_write_batch_with_sync(batch, false)
        .context("PROPOSED_BLOCKS_CLEANUP_COMMIT")
}

/// Appends stale proposed-block row deletions to a caller-owned batch.
///
/// The helper performs no commit and no in-memory mutation. It returns the
/// exact number of proposed-block keys appended, allowing a service-level
/// transaction to combine durable work and publish sibling state only after a
/// single successful commit. Empty candidates append nothing and return zero.
pub fn append_proposed_blocks_cleanup_to_batch(
    storage: &Storage,
    batch: &mut StorageWriteBatch,
    removed: &[ProposedBlockPeriodHashes],
) -> Result<u64> {
    let mut appended = 0_u64;
    for period_hashes in removed {
        for hash in &period_hashes.block_hashes {
            storage
                .batch_delete_raw(batch, Column::ProposedPbftBlocks, hash.as_bytes())
                .context("PROPOSED_BLOCKS_CLEANUP_DELETE")?;
            appended = appended
                .checked_add(1)
                .context("PROPOSED_BLOCKS_CLEANUP_COUNT_OVERFLOW")?;
        }
    }
    Ok(appended)
}
