//! Native proposed PBFT block index and application runtime.
//!
//! This module owns the deterministic period/hash cache, proposal payload bytes,
//! and validation flags used by PBFT proposal handling. Legacy C++ behavior is
//! preserved at the domain boundary: duplicate insertions are rejected, validity
//! is tracked per `(period, hash)`, and stale-period cleanup returns removed
//! block hashes. Native storage helpers own proposed-block restore and cleanup
//! batches so the bridge does not iterate or mutate storage columns directly.

mod persistence;
pub use persistence::{
    append_proposed_blocks_cleanup_to_batch, cleanup_proposed_blocks_storage,
    restore_proposed_blocks_from_storage, save_proposed_block_storage,
};

use anyhow::{Context, Result, anyhow};
use ethereum_types::H256;
use rustaxa_storage::{Column, Storage, StorageWriteBatch};
use rustaxa_types::codec::rlp::pbft::SignedPbftBlockRlp;
use rustaxa_types::pbft::PbftBlockLink;
use std::collections::{BTreeMap, btree_map::Entry};
use std::convert::TryFrom;
use std::sync::{Arc, LockResult, RwLock, RwLockReadGuard, RwLockWriteGuard};

#[derive(Debug, Clone, PartialEq, Eq)]
struct ProposedBlockState {
    block_rlp: Vec<u8>,
    pivot_hash: H256,
    is_valid: bool,
}

/// Snapshot of one proposed PBFT block entry.
///
/// Inputs/outputs:
/// - `period`: PBFT period that owns the proposal.
/// - `block_hash`: proposed PBFT block hash.
/// - `block_rlp`: serialized PBFT block bytes for bridge reconstruction.
/// - `is_valid`: cached result of expensive PBFT block validation.
///
/// Invariants:
/// - each `(period, block_hash)` pair appears at most once in a
///   `ProposedBlocks` index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposedBlockEntry {
    pub period: u64,
    pub block_hash: H256,
    pub block_rlp: Vec<u8>,
    pub pivot_hash: H256,
    pub is_valid: bool,
}

/// Compact metadata for one proposed PBFT block.
///
/// Inputs/outputs:
/// - `period` and `block_hash` identify the proposed block.
/// - `pivot_hash` is decoded from canonical RLP during storage restore or
///   supplied by the temporary C++ sidecar during live insertion.
/// - `is_valid` is the Rust-owned validation cache bit.
///
/// Invariants:
/// - The metadata is available without returning block RLP to C++ callers that
///   only need compact facts for ranking or cached-valid decisions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProposedBlockMetadata {
    pub period: u64,
    pub block_hash: H256,
    pub pivot_hash: H256,
    pub is_valid: bool,
}

/// Proposed block hashes grouped by PBFT period.
///
/// This payload is intended for cleanup and DB-delete callers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposedBlockPeriodHashes {
    pub period: u64,
    pub block_hashes: Vec<H256>,
}

/// Proposed blocks grouped by PBFT period.
///
/// Period order is ascending. Block order within each period is ascending by
/// block hash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposedBlockPeriod {
    pub period: u64,
    pub blocks: Vec<ProposedBlockEntry>,
}

/// Proposed PBFT block restored from native storage.
///
/// The payload carries the decoded period/hash facts and preserves the stored
/// canonical block bytes for the live proposed-block index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposedBlockStorageEntry {
    /// PBFT period decoded from the stored proposed block.
    pub period: u64,
    /// Canonical PBFT block hash decoded from the stored proposed block.
    pub block_hash: H256,
    /// Pivot DAG block hash decoded from the stored proposed block.
    pub pivot_hash: H256,
    /// Stored signed PBFT block RLP bytes.
    pub block_rlp: Vec<u8>,
}

/// Rust-owned proposed PBFT block index.
///
/// The index tracks proposal membership, proposal payload bytes, and validation
/// flag per period/hash. Persistence is intentionally external: callers decide
/// when to write or delete DB entries and can use cleanup/snapshot outputs to
/// drive those side effects.
#[derive(Debug, Default, Clone)]
pub struct ProposedBlocks {
    blocks: BTreeMap<u64, BTreeMap<H256, ProposedBlockState>>,
}

impl ProposedBlocks {
    /// Creates an empty proposed block index.
    pub fn new() -> Self {
        Self::default()
    }

    /// Inserts a proposed block with an initially invalid validation cache bit.
    ///
    /// Returns `true` when the block was newly inserted and `false` when the
    /// same period/hash already existed. Existing entries are not overwritten.
    pub fn push(
        &mut self,
        period: u64,
        block_hash: H256,
        pivot_hash: H256,
        block_rlp: Vec<u8>,
    ) -> bool {
        match self.blocks.entry(period).or_default().entry(block_hash) {
            Entry::Vacant(entry) => {
                entry.insert(ProposedBlockState {
                    block_rlp,
                    pivot_hash,
                    is_valid: false,
                });
                true
            }
            Entry::Occupied(_) => false,
        }
    }

    /// Marks an existing proposed block as valid.
    ///
    /// Returns an error when the block is absent. The C++ legacy code asserted
    /// this invariant; the Rust rewrite reports it explicitly instead of
    /// dereferencing an invalid iterator.
    pub fn mark_valid(&mut self, period: u64, block_hash: H256) -> Result<()> {
        let valid = self
            .blocks
            .get_mut(&period)
            .and_then(|period_blocks| period_blocks.get_mut(&block_hash));
        let Some(valid) = valid else {
            return Err(anyhow!(
                "cannot mark missing proposed PBFT block as valid: period {period}, hash {block_hash:#x}"
            ));
        };
        valid.is_valid = true;
        Ok(())
    }

    /// Returns the proposed block entry for `period` and `block_hash`.
    pub fn get(&self, period: u64, block_hash: H256) -> Option<ProposedBlockEntry> {
        self.blocks
            .get(&period)
            .and_then(|period_blocks| period_blocks.get(&block_hash))
            .map(|state| ProposedBlockEntry {
                period,
                block_hash,
                block_rlp: state.block_rlp.clone(),
                pivot_hash: state.pivot_hash,
                is_valid: state.is_valid,
            })
    }

    /// Returns compact metadata for `period` and `block_hash` without block RLP.
    pub fn metadata(&self, period: u64, block_hash: H256) -> Option<ProposedBlockMetadata> {
        self.blocks
            .get(&period)
            .and_then(|period_blocks| period_blocks.get(&block_hash))
            .map(|state| ProposedBlockMetadata {
                period,
                block_hash,
                pivot_hash: state.pivot_hash,
                is_valid: state.is_valid,
            })
    }

    /// Returns true when `period` contains `block_hash`.
    pub fn contains(&self, period: u64, block_hash: H256) -> bool {
        self.get(period, block_hash).is_some()
    }

    /// Removes and returns all proposed block hashes with period lower than `period`.
    pub fn cleanup_before(&mut self, period: u64) -> Vec<ProposedBlockPeriodHashes> {
        let old_periods = self
            .blocks
            .keys()
            .copied()
            .take_while(|candidate| *candidate < period)
            .collect::<Vec<_>>();

        old_periods
            .into_iter()
            .filter_map(|old_period| {
                self.blocks
                    .remove(&old_period)
                    .map(|blocks| ProposedBlockPeriodHashes {
                        period: old_period,
                        block_hashes: blocks.into_keys().collect(),
                    })
            })
            .collect()
    }

    /// Returns all cleanup candidate periods and hashes for `< period`.
    ///
    /// This is the non-mutating half of legacy cleanup flow where callers first
    /// delete persisted entries and then drop periods from memory.
    pub fn cleanup_candidates(&self, period: u64) -> Vec<ProposedBlockPeriodHashes> {
        self.blocks
            .iter()
            .take_while(|(candidate, _)| **candidate < period)
            .map(|(candidate, hashes)| ProposedBlockPeriodHashes {
                period: *candidate,
                block_hashes: hashes.keys().copied().collect(),
            })
            .collect()
    }

    /// Removes one period from the in-memory cache.
    pub fn remove_period(&mut self, period: u64) {
        self.blocks.remove(&period);
    }

    /// Returns all proposed blocks grouped by ascending period.
    pub fn snapshot(&self) -> Vec<ProposedBlockPeriod> {
        self.blocks
            .iter()
            .map(|(period, blocks)| ProposedBlockPeriod {
                period: *period,
                blocks: blocks
                    .iter()
                    .map(|(block_hash, state)| ProposedBlockEntry {
                        period: *period,
                        block_hash: *block_hash,
                        block_rlp: state.block_rlp.clone(),
                        pivot_hash: state.pivot_hash,
                        is_valid: state.is_valid,
                    })
                    .collect(),
            })
            .collect()
    }

    /// Returns all proposed blocks as a flat list in deterministic order.
    pub fn snapshot_entries(&self) -> Vec<ProposedBlockEntry> {
        self.snapshot()
            .into_iter()
            .flat_map(|period| period.blocks)
            .collect()
    }
}

/// Application-owned proposed-block runtime.
///
/// This owner binds the deterministic proposed-block index, its native storage
/// handle, and the sibling read/write lock used by PBFT proposal and vote
/// selection. It is independent from CXX and may be constructed and tested by
/// native Rust callers.
///
/// Persistence-changing operations commit storage before publishing the
/// corresponding in-memory mutation. Callers composing proposed blocks with
/// other PBFT domains may borrow the lock through [`Self::read`] and
/// [`Self::write`]; the guard never exposes or depends on bridge types.
#[derive(Clone)]
pub struct ProposedBlocksService {
    storage: Option<Arc<Storage>>,
    blocks: Arc<RwLock<ProposedBlocks>>,
}

impl ProposedBlocksService {
    /// Restores a storage-backed application runtime before publication.
    ///
    /// Corrupt rows, iterator failures, and key/hash mismatches fail
    /// construction without publishing a partially restored runtime.
    pub fn restore(storage: Arc<Storage>) -> Result<Self> {
        let mut blocks = ProposedBlocks::new();
        for entry in restore_proposed_blocks_from_storage(storage.as_ref())? {
            blocks.push(
                entry.period,
                entry.block_hash,
                entry.pivot_hash,
                entry.block_rlp,
            );
        }
        Ok(Self {
            storage: Some(storage),
            blocks: Arc::new(RwLock::new(blocks)),
        })
    }

    /// Creates a proposed-block service from explicit native parts.
    ///
    /// This constructor supports focused native fixtures. Storage-changing
    /// methods return `PBFT_SERVICE_STORAGE_UNAVAILABLE` when `storage` is
    /// absent; production construction supplies the application-owned storage.
    pub fn from_parts(storage: Option<Arc<Storage>>, blocks: ProposedBlocks) -> Self {
        Self {
            storage,
            blocks: Arc::new(RwLock::new(blocks)),
        }
    }

    /// Borrows the proposed-block index for a composed PBFT operation.
    ///
    /// This internal composition accessor supports native leader selection and
    /// combined period cleanup. It must not be used for standalone persistence
    /// mutation or exposed through CXX.
    pub fn read(&self) -> LockResult<RwLockReadGuard<'_, ProposedBlocks>> {
        self.blocks.read()
    }

    /// Mutably borrows the proposed-block index for a composed PBFT operation.
    ///
    /// This has the same internal composition restriction as [`Self::read`].
    pub fn write(&self) -> LockResult<RwLockWriteGuard<'_, ProposedBlocks>> {
        self.blocks.write()
    }

    /// Persists and then publishes one proposed PBFT block.
    ///
    /// Duplicate period/hash insertions still overwrite the durable row before
    /// returning `false`, preserving legacy ordering.
    pub fn push_with_storage(
        &self,
        period: u64,
        block_hash: H256,
        pivot_hash: H256,
        block_rlp: Vec<u8>,
    ) -> Result<bool> {
        let storage = self
            .storage
            .as_ref()
            .context("PBFT_SERVICE_STORAGE_UNAVAILABLE")?;
        let mut blocks = self
            .blocks
            .write()
            .map_err(|_| anyhow!("PBFT_SERVICE_PROPOSED_BLOCKS_LOCK_POISONED"))?;
        let entry = save_proposed_block_storage(
            storage.as_ref(),
            period,
            block_hash,
            pivot_hash,
            block_rlp.as_slice(),
        )?;
        Ok(blocks.push(
            entry.period,
            entry.block_hash,
            entry.pivot_hash,
            entry.block_rlp,
        ))
    }

    /// Marks one existing proposal valid in the process-local validation cache.
    pub fn mark_valid(&self, period: u64, block_hash: H256) -> Result<()> {
        self.blocks
            .write()
            .map_err(|_| anyhow!("PBFT_SERVICE_PROPOSED_BLOCKS_LOCK_POISONED"))?
            .mark_valid(period, block_hash)
    }

    /// Returns an owned proposal entry, including canonical block bytes.
    pub fn get(&self, period: u64, block_hash: H256) -> Option<ProposedBlockEntry> {
        self.blocks
            .read()
            .expect("proposed blocks lock poisoned")
            .get(period, block_hash)
    }

    /// Returns compact proposal metadata without copying canonical block bytes.
    pub fn metadata(&self, period: u64, block_hash: H256) -> Option<ProposedBlockMetadata> {
        self.blocks
            .read()
            .expect("proposed blocks lock poisoned")
            .metadata(period, block_hash)
    }

    /// Reports whether the application runtime contains `period`/`block_hash`.
    pub fn contains(&self, period: u64, block_hash: H256) -> bool {
        self.blocks
            .read()
            .expect("proposed blocks lock poisoned")
            .contains(period, block_hash)
    }

    /// Deletes stale durable rows, then removes the same periods from memory.
    pub fn cleanup_with_storage(&self, period: u64) -> Result<Vec<ProposedBlockPeriodHashes>> {
        let mut blocks = self
            .blocks
            .write()
            .map_err(|_| anyhow!("PBFT_SERVICE_PROPOSED_BLOCKS_LOCK_POISONED"))?;
        let removed = blocks.cleanup_candidates(period);
        if removed.is_empty() {
            return Ok(Vec::new());
        }
        let storage = self
            .storage
            .as_ref()
            .context("PBFT_SERVICE_STORAGE_UNAVAILABLE")?;
        cleanup_proposed_blocks_storage(storage.as_ref(), &removed)
            .context("PROPOSED_BLOCKS_CLEANUP_STORAGE")?;
        for period_hashes in &removed {
            blocks.remove_period(period_hashes.period);
        }
        Ok(removed)
    }

    /// Returns every live proposal as an owned deterministic snapshot.
    pub fn snapshot_entries(&self) -> Vec<ProposedBlockEntry> {
        self.blocks
            .read()
            .expect("proposed blocks lock poisoned")
            .snapshot_entries()
    }

    /// Returns a deterministic owned snapshot without panicking on lock poison.
    ///
    /// Native application pipelines use this form so no packet effects are
    /// queued from a partial snapshot when sibling state is unavailable.
    pub fn try_snapshot_entries(&self) -> Result<Vec<ProposedBlockEntry>> {
        Ok(self
            .blocks
            .read()
            .map_err(|_| anyhow!("PBFT_SERVICE_PROPOSED_BLOCKS_LOCK_POISONED"))?
            .snapshot_entries())
    }

    /// Returns all live proposals grouped by ascending period.
    pub fn snapshot(&self) -> Vec<ProposedBlockPeriod> {
        self.blocks
            .read()
            .expect("proposed blocks lock poisoned")
            .snapshot()
    }
}

#[cfg(test)]
mod tests;
