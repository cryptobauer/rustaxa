//! DAG repository writes for blocks, counters, and proposal periods.

use super::*;

impl<D: DbReader + DbWriter> DagRepository<D> {
    /// Persists a non-finalized DAG block, updates level index entries, and
    /// increments DAG block and edge counters atomically.
    /// C++ mapping: `DbStorage::saveDagBlock(const std::shared_ptr<DagBlock>&, Batch*)` (no batch path).
    pub fn write(&self, hash: H256, level: u64, tips_count: u64, block_rlp: &[u8]) -> Result<()> {
        let mut write_batch = self.db.create_batch();
        let _ = self.append_write_to_batch(&mut write_batch, hash, level, tips_count, block_rlp)?;
        self.db.commit_batch(write_batch)
    }

    /// Appends a non-finalized DAG block, its level index, and updated counters
    /// to a caller-owned batch without committing it.
    ///
    /// Counter values are read before staging and returned as
    /// `(dag_blocks, dag_edges)` so callers can construct an infallible
    /// post-commit report. Callers must serialize competing DAG writes until the
    /// shared batch commits so the staged absolute counters remain authoritative.
    pub fn append_write_to_batch(
        &self,
        write_batch: &mut D::Batch,
        hash: H256,
        level: u64,
        tips_count: u64,
        block_rlp: &[u8],
    ) -> Result<(u64, u64)> {
        self.db
            .batch_put(write_batch, Column::DagBlocks, hash.as_bytes(), block_rlp)?;

        let level_bytes = self.encode_level_hashes(level, hash)?;
        self.db.batch_put(
            write_batch,
            Column::DagBlocksLevel,
            &level.to_le_bytes(),
            &level_bytes,
        )?;

        let dag_blocks_count = self
            .status_field(StatusField::DagBlkCount as u8)?
            .wrapping_add(1);
        let dag_edge_count = self
            .status_field(StatusField::DagEdgeCount as u8)?
            .wrapping_add(tips_count.wrapping_add(1));

        self.db.batch_put(
            write_batch,
            Column::Status,
            &[StatusField::DagBlkCount as u8],
            &dag_blocks_count.to_le_bytes(),
        )?;
        self.db.batch_put(
            write_batch,
            Column::Status,
            &[StatusField::DagEdgeCount as u8],
            &dag_edge_count.to_le_bytes(),
        )?;
        Ok((dag_blocks_count, dag_edge_count))
    }

    /// Stores finalized DAG block location (period, position) for a block hash.
    /// C++ mapping: `DbStorage::addDagBlockPeriodToBatch(blk_hash_t const&, PbftPeriod, uint32_t, Batch&)`.
    pub fn write_period(&self, hash: H256, period: u64, position: u32) -> Result<()> {
        let mut stream = rlp::RlpStream::new_list(2);
        stream.append(&period);
        stream.append(&position);

        self.db.put(
            Column::DagBlockPeriod,
            hash.as_bytes(),
            stream.out().as_ref(),
        )
    }

    /// Appends finalized DAG block location bytes to a caller-owned storage batch.
    ///
    /// Inputs:
    /// - `batch`: Rust storage write batch that owns the eventual atomic commit.
    /// - `hash`: canonical DAG block hash used as the index key.
    /// - `period`: finalized PBFT period for the DAG block.
    /// - `position`: DAG block position inside that finalized period.
    ///
    /// Outputs:
    /// - Appends a put in `dag_block_period` with the legacy RLP `[period,
    ///   position]` payload.
    ///
    /// Invariants and edge behavior:
    /// - Existing entries for the same hash are overwritten, matching legacy
    ///   RocksDB put semantics.
    pub fn write_period_in_batch(
        &self,
        batch: &mut D::Batch,
        hash: H256,
        period: u64,
        position: u32,
    ) -> Result<()> {
        let mut stream = rlp::RlpStream::new_list(2);
        stream.append(&period);
        stream.append(&position);

        self.db.batch_put(
            batch,
            Column::DagBlockPeriod,
            hash.as_bytes(),
            stream.out().as_ref(),
        )
    }

    /// Appends a non-finalized DAG block write to a caller-owned storage batch.
    ///
    /// Inputs:
    /// - `batch`: Rust storage write batch that owns the eventual atomic commit.
    /// - `hash`: canonical DAG block hash used as the block payload key.
    /// - `level`: DAG level used to update the level-to-hashes index.
    /// - `block_rlp`: canonical legacy DAG block RLP payload.
    /// - `dag_blocks_count`: final DAG block-count sidecar value to persist.
    /// - `dag_edge_count`: final DAG edge-count sidecar value to persist.
    ///
    /// Outputs:
    /// - Appends a block payload put, a level-index put, and status sidecar
    ///   puts to the same batch without committing it.
    ///
    /// Invariants and edge behavior:
    /// - Level indexes are merged with currently persisted hashes and the new
    ///   hash. Callers that stage multiple same-level block writes in one batch
    ///   should use `update_counters_in_batch` for aggregate index updates.
    /// - Status fields use explicit final values supplied by the compatibility
    ///   shim because those in-memory sidecars remain C++ materialized for now.
    pub fn write_in_batch(
        &self,
        batch: &mut D::Batch,
        hash: H256,
        level: u64,
        block_rlp: &[u8],
        dag_blocks_count: u64,
        dag_edge_count: u64,
    ) -> Result<()> {
        self.db
            .batch_put(batch, Column::DagBlocks, hash.as_bytes(), block_rlp)?;

        let level_bytes = self.encode_level_hashes(level, hash)?;
        self.db.batch_put(
            batch,
            Column::DagBlocksLevel,
            &level.to_le_bytes(),
            &level_bytes,
        )?;

        self.write_status_counts_in_batch(batch, dag_blocks_count, dag_edge_count)
    }

    /// Appends DAG level-index and status sidecar updates to a caller-owned
    /// storage batch.
    ///
    /// Inputs:
    /// - `updates`: block hash, level, and tips-count facts for all blocks that
    ///   need counter/index updates in this batch.
    /// - `dag_blocks_count` and `dag_edge_count`: final sidecar values to store.
    ///
    /// Outputs:
    /// - Appends one level-index put per affected level and one put for each DAG
    ///   status sidecar field.
    ///
    /// Invariants and edge behavior:
    /// - Updates are grouped by level before encoding so multiple same-level
    ///   blocks staged in the same batch cannot overwrite each other.
    /// - Empty update sets append no operations.
    pub fn update_counters_in_batch(
        &self,
        batch: &mut D::Batch,
        updates: &[(H256, u64, u64)],
        dag_blocks_count: u64,
        dag_edge_count: u64,
    ) -> Result<()> {
        if updates.is_empty() {
            return Ok(());
        }

        let mut level_hashes = BTreeMap::<u64, BTreeSet<H256>>::new();
        for (hash, level, _) in updates {
            if !level_hashes.contains_key(level) {
                level_hashes.insert(*level, self.hashes_at_level(*level)?.into_iter().collect());
            }
            if let Some(hashes) = level_hashes.get_mut(level) {
                hashes.insert(*hash);
            }
        }

        for (level, hashes) in level_hashes {
            let mut stream = rlp::RlpStream::new_list(hashes.len());
            for hash in hashes {
                stream.append(&hash);
            }
            self.db.batch_put(
                batch,
                Column::DagBlocksLevel,
                &level.to_le_bytes(),
                stream.out().as_ref(),
            )?;
        }

        self.write_status_counts_in_batch(batch, dag_blocks_count, dag_edge_count)
    }

    /// Appends a non-finalized DAG block payload delete to a caller-owned
    /// storage batch.
    ///
    /// Inputs:
    /// - `batch`: Rust storage write batch that owns the eventual atomic commit.
    /// - `hash`: canonical DAG block hash key to remove from `dag_blocks`.
    ///
    /// Outputs:
    /// - Appends a delete for the non-finalized DAG block payload.
    ///
    /// Invariants and edge behavior:
    /// - Missing rows are ignored by the underlying storage engine, matching
    ///   legacy RocksDB delete semantics.
    pub fn remove_in_batch(&self, batch: &mut D::Batch, hash: H256) -> Result<()> {
        self.db
            .batch_delete(batch, Column::DagBlocks, hash.as_bytes())
    }

    /// Updates level index and DAG counters for an already-saved block.
    /// C++ mapping: `DbStorage::updateDagBlockCounters(std::vector<std::shared_ptr<DagBlock>>)`.
    pub fn update_counter(&self, hash: H256, level: u64, tips_count: u64) -> Result<()> {
        let mut write_batch = self.db.create_batch();

        let level_bytes = self.encode_level_hashes(level, hash)?;
        self.db.batch_put(
            &mut write_batch,
            Column::DagBlocksLevel,
            &level.to_le_bytes(),
            &level_bytes,
        )?;

        let dag_blocks_count = self
            .status_field(StatusField::DagBlkCount as u8)?
            .wrapping_add(1);
        let dag_edge_count = self
            .status_field(StatusField::DagEdgeCount as u8)?
            .wrapping_add(tips_count.wrapping_add(1));

        self.db.batch_put(
            &mut write_batch,
            Column::Status,
            &[StatusField::DagBlkCount as u8],
            &dag_blocks_count.to_le_bytes(),
        )?;
        self.db.batch_put(
            &mut write_batch,
            Column::Status,
            &[StatusField::DagEdgeCount as u8],
            &dag_edge_count.to_le_bytes(),
        )?;

        self.db.commit_batch(write_batch)
    }

    /// Removes a non-finalized DAG block payload by hash.
    /// C++ mapping: `DbStorage::removeDagBlock(blk_hash_t const&)`.
    pub fn remove(&self, hash: H256) -> Result<()> {
        self.db.delete(Column::DagBlocks, hash.as_bytes())
    }

    /// Writes the proposal-period mapping entry for a DAG level.
    /// C++ mapping: `DbStorage::saveProposalPeriodDagLevelsMap(uint64_t, PbftPeriod)`.
    pub fn write_proposal_period_at_level(&self, level: u64, period: u64) -> Result<()> {
        self.db.put(
            Column::ProposalPeriodLevelsMap,
            &level.to_le_bytes(),
            &period.to_le_bytes(),
        )
    }

    /// Appends a proposal-period mapping entry to a caller-owned storage batch.
    ///
    /// Inputs:
    /// - `batch`: Rust storage write batch that owns the eventual atomic commit.
    /// - `level`: DAG anchor level used as the sparse lookup key.
    /// - `period`: PBFT period active from that level boundary.
    ///
    /// Outputs:
    /// - Appends a put in `proposal_period_levels_map`.
    ///
    /// Invariants and edge behavior:
    /// - Key and value are little-endian `uint64_t`, matching the existing
    ///   compatibility layout used by sparse `get_at_or_after` lookups.
    /// - Existing entries for the same level are overwritten.
    pub fn write_proposal_period_at_level_in_batch(
        &self,
        batch: &mut D::Batch,
        level: u64,
        period: u64,
    ) -> Result<()> {
        self.db.batch_put(
            batch,
            Column::ProposalPeriodLevelsMap,
            &level.to_le_bytes(),
            &period.to_le_bytes(),
        )
    }

    // Helper

    pub(super) fn encode_level_hashes(&self, level: u64, new_hash: H256) -> Result<Vec<u8>> {
        let existing = self.hashes_at_level(level)?;
        let mut merged = BTreeSet::new();
        for hash in existing {
            merged.insert(hash);
        }
        merged.insert(new_hash);

        let mut stream = rlp::RlpStream::new_list(merged.len());
        for hash in merged {
            stream.append(&hash);
        }
        Ok(stream.out().to_vec())
    }

    pub(super) fn status_field(&self, field: u8) -> Result<u64> {
        let Some(value) = self.db.get(Column::Status, &[field])? else {
            return Ok(0);
        };
        let value = value.as_ref();
        if value.len() != std::mem::size_of::<u64>() {
            return Err(StorageError::Read(format!(
                "Invalid status value size: expected {}, got {}",
                std::mem::size_of::<u64>(),
                value.len()
            ))
            .into());
        }

        let mut bytes = [0u8; 8];
        bytes.copy_from_slice(value);
        Ok(u64::from_le_bytes(bytes))
    }

    pub(super) fn write_status_counts_in_batch(
        &self,
        batch: &mut D::Batch,
        dag_blocks_count: u64,
        dag_edge_count: u64,
    ) -> Result<()> {
        self.db.batch_put(
            batch,
            Column::Status,
            &[StatusField::DagBlkCount as u8],
            &dag_blocks_count.to_le_bytes(),
        )?;
        self.db.batch_put(
            batch,
            Column::Status,
            &[StatusField::DagEdgeCount as u8],
            &dag_edge_count.to_le_bytes(),
        )
    }
}
