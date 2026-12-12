//! DAG repository writes for blocks, counters, and proposal periods.

use super::*;

impl<D: DbReader + DbWriter> DagRepository<D> {
    /// Persists a non-finalized DAG block, updates level index entries, and
    /// increments DAG block and edge counters atomically.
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

    /// Stages the RLP location `[period, position]` under the finalized DAG block hash.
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

    /// Stages a pending block, its level index and absolute block and edge counts.
    ///
    /// The index read sees only persisted hashes. For several blocks at one level,
    /// use `update_counters_in_batch` to include every hash in the final index.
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

    /// Groups `(hash, level, tip count)` entries by level so that one index write
    /// includes all hashes at that level. The caller supplies absolute counts.
    /// An empty slice leaves both indexes and counters unchanged.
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

        self.append_level_hashes(batch, updates)?;
        self.write_status_counts_in_batch(batch, dag_blocks_count, dag_edge_count)
    }

    /// Merges sorted level indexes and counts all input edges, including repeated facts.
    pub(super) fn append_level_hashes(
        &self,
        batch: &mut D::Batch,
        updates: &[(H256, u64, u64)],
    ) -> Result<u64> {
        let mut level_hashes = BTreeMap::<u64, BTreeSet<H256>>::new();
        let mut edge_count_delta = 0_u64;
        for (hash, level, tips) in updates {
            let hashes = match level_hashes.entry(*level) {
                std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    entry.insert(self.hashes_at_level(*level)?.into_iter().collect())
                }
            };
            hashes.insert(*hash);
            edge_count_delta = edge_count_delta.wrapping_add(tips.wrapping_add(1));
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

        Ok(edge_count_delta)
    }

    /// Stages removal of the pending block payload. The level index is unchanged.
    pub fn remove_in_batch(&self, batch: &mut D::Batch, hash: H256) -> Result<()> {
        self.db
            .batch_delete(batch, Column::DagBlocks, hash.as_bytes())
    }

    /// Removes a non-finalized DAG block payload by hash.
    pub fn remove(&self, hash: H256) -> Result<()> {
        self.db.delete(Column::DagBlocks, hash.as_bytes())
    }

    /// Writes the proposal-period mapping entry for a DAG level.
    pub fn write_proposal_period_at_level(&self, level: u64, period: u64) -> Result<()> {
        self.db.put(
            Column::ProposalPeriodLevelsMap,
            &level.to_le_bytes(),
            &period.to_le_bytes(),
        )
    }

    /// Stages a proposal period under its upper DAG level boundary. Queries seek
    /// the first stored level greater than or equal to the requested level.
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
