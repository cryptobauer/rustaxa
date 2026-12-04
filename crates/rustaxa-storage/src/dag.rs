use anyhow::Result;
use ethereum_types::H256;
use rustaxa_types::DagBlock;
use rustaxa_types::codec::rlp::dag::FinalizedDagBlockBundleRlp;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crate::db::{DbReader, DbWriter};
use crate::{Column, StatusField, StorageError};

pub struct DagRepository<D: DbReader> {
    db: Arc<D>,
}

impl<D: DbReader> DagRepository<D> {
    /// Creates a DAG repository over the shared database handle.
    pub fn new(db: Arc<D>) -> Self {
        DagRepository { db }
    }

    /// Returns true when a DAG block is present in either non-finalized storage
    /// or in finalized period indexing data.
    /// C++ mapping: `DbStorage::dagBlockInDb(blk_hash_t const&)`.
    pub fn exists(&self, block: H256) -> Result<bool> {
        // Check potentially non-finalized consensus data.
        if self.db.exist(Column::DagBlocks, block.as_bytes())? {
            return Ok(true);
        }

        // Check finalized consensus data.
        self.db.exist(Column::DagBlockPeriod, block.as_bytes())
    }

    /// Loads and decodes a DAG block by hash, resolving from non-finalized
    /// storage first and then from finalized period data.
    /// C++ mapping: `DbStorage::getDagBlock(blk_hash_t const&)`.
    pub fn by_hash(&self, block: H256) -> Result<DagBlock> {
        let bytes = self.by_hash_rlp(block)?;
        DagBlock::try_from(rustaxa_types::codec::rlp::dag::DagBlockRlp::new(&bytes))
    }

    /// Loads the serialized DAG block RLP by hash and returns `None` when the
    /// block cannot be resolved in either non-finalized or finalized storage.
    pub fn by_hash_rlp_optional(&self, block: H256) -> Result<Option<Vec<u8>>> {
        if let Some(bytes) = self.non_finalized_rlp(block)? {
            return Ok(Some(bytes));
        }
        if let Some(val) = self.db.get(Column::DagBlockPeriod, block.as_bytes())? {
            let rlp = rlp::Rlp::new(val.as_ref());
            let period: u64 = rlp.val_at(0)?;
            let position: usize = rlp.val_at(1)?;

            if let Some(period_data) = self.db.get(Column::PeriodData, &period.to_le_bytes())? {
                let period_rlp = rlp::Rlp::new(period_data.as_ref());
                // DAG_BLOCKS_POS_IN_PERIOD_DATA = 2 in C++
                let dag_blocks_bundle_rlp = period_rlp.at(2)?;
                return Ok(Some(
                    FinalizedDagBlockBundleRlp::new(dag_blocks_bundle_rlp.as_raw())
                        .canonical_block_rlp(position)?,
                ));
            }
        }
        Ok(None)
    }

    /// Reads the standalone DAG row before checking finalized period data.
    pub fn non_finalized_rlp(&self, block: H256) -> Result<Option<Vec<u8>>> {
        Ok(self
            .db
            .get(Column::DagBlocks, block.as_bytes())?
            .map(|value| value.as_ref().to_vec()))
    }

    /// Loads the serialized DAG block RLP by hash using both non-finalized and
    /// finalized storage layouts.
    /// C++ mapping: `DbStorage::getDagBlock(blk_hash_t const&)`.
    pub fn by_hash_rlp(&self, block: H256) -> Result<Vec<u8>> {
        self.by_hash_rlp_optional(block)?
            .ok_or_else(|| StorageError::Dag("DAG block not found".to_string()).into())
    }

    /// Returns finalized period and position for a DAG block that is already
    /// indexed as finalized.
    /// C++ mapping: `DbStorage::getDagBlockPeriod(blk_hash_t const&)`.
    pub fn period(&self, block: H256) -> Result<(u64, u32)> {
        self.period_optional(block)?
            .ok_or_else(|| StorageError::Dag("DAG block not found".to_string()).into())
    }

    /// Returns finalized period and position for a DAG block, or `None` when
    /// no finalized location is recorded.
    pub fn period_optional(&self, block: H256) -> Result<Option<(u64, u32)>> {
        let Some(value) = self.db.get(Column::DagBlockPeriod, block.as_bytes())? else {
            return Ok(None);
        };

        let rlp = rlp::Rlp::new(value.as_ref());
        let period: u64 = rlp.val_at(0)?;
        let position: u32 = rlp.val_at(1)?;
        Ok(Some((period, position)))
    }

    /// Returns the highest DAG level currently indexed, or zero when empty.
    /// C++ mapping: `DbStorage::getLastBlocksLevel() const`.
    pub fn last_level(&self) -> Result<u64> {
        let mut iter = self.db.iter_rev(Column::DagBlocksLevel);
        if let Some(res) = iter.next() {
            let (key, _) = res?;
            if key.len() == 8 {
                let mut bytes = [0u8; 8];
                bytes.copy_from_slice(&key);
                return Ok(u64::from_le_bytes(bytes));
            }
        }
        Ok(0)
    }

    /// Returns all DAG block hashes stored for a single level.
    /// C++ mapping: `DbStorage::getBlocksByLevel(level_t)`.
    pub fn hashes_at_level(&self, level: u64) -> Result<Vec<H256>> {
        match self.db.get(Column::DagBlocksLevel, &level.to_le_bytes())? {
            Some(value) => {
                let rlp = rlp::Rlp::new(value.as_ref());
                let hashes: Vec<H256> = rlp.as_list()?;
                Ok(hashes)
            }
            None => Ok(vec![]),
        }
    }

    /// Returns hashes for a contiguous level window, skipping genesis level.
    /// C++ mapping: `DbStorage::getDagBlocksAtLevel(level_t, int)` (hash collection stage).
    pub fn hashes_at_level_range(&self, level: u64, number_of_levels: u32) -> Result<Vec<H256>> {
        let hashes = (0..number_of_levels)
            .map(|depth| level + depth as u64)
            .filter(|&lvl| lvl > 0) // Skip genesis
            .try_fold(Vec::new(), |mut acc, lvl| {
                acc.extend(self.hashes_at_level(lvl)?);
                Ok::<Vec<H256>, anyhow::Error>(acc)
            })?;

        Ok(hashes)
    }

    /// Resolves the proposal period associated with a DAG level using the first
    /// mapping entry at-or-after the requested level.
    /// C++ mapping: `DbStorage::getProposalPeriodForDagLevel(uint64_t)`.
    pub fn proposal_period_at_level(&self, level: u64) -> Result<Option<u64>> {
        match self
            .db
            .get_at_or_after(Column::ProposalPeriodLevelsMap, &level.to_le_bytes())?
        {
            Some((_key, value)) => {
                if value.as_ref().len() != 8 {
                    return Err(StorageError::Dag("Invalid period data size".to_string()).into());
                }
                let mut bytes = [0u8; 8];
                bytes.copy_from_slice(value.as_ref());
                Ok(Some(u64::from_le_bytes(bytes)))
            }
            None => Ok(None),
        }
    }

    /// Returns serialized DAG blocks for a contiguous level window, omitting
    /// hashes that cannot be resolved to block payloads.
    pub fn at_level_range(&self, level: u64, number_of_levels: u32) -> Result<Vec<Vec<u8>>> {
        let mut res = Vec::new();
        for i in 0..number_of_levels {
            let l = level + i as u64;
            let blocks = self.hashes_at_level(l)?;
            for hash in blocks {
                if let Ok(rlp) = self.by_hash_rlp(hash) {
                    res.push(rlp);
                }
            }
        }
        Ok(res)
    }

    /// Groups non-finalized DAG blocks by level, preserving each block's raw RLP.
    /// C++ mapping: `DbStorage::getNonfinalizedDagBlocks()`.
    pub fn non_finalized(&self) -> Result<BTreeMap<u64, Vec<Vec<u8>>>> {
        let mut map: BTreeMap<u64, Vec<Vec<u8>>> = BTreeMap::new();
        for res in self.db.iter(Column::DagBlocks) {
            let (_, val) = res?;
            let rlp = rlp::Rlp::new(&val);
            let level: u64 = rlp.val_at(1)?;
            map.entry(level).or_default().push(val.into_vec());
        }
        Ok(map)
    }
}

mod finalization;
mod write;

#[cfg(test)]
mod tests;
