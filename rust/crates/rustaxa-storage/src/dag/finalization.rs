//! DAG index and payload cleanup for finalized periods.

use super::*;

impl<D: DbReader + DbWriter> DagRepository<D> {
    /// Applies finalized DAG cleanup side effects in one storage batch.
    ///
    /// Inputs:
    /// - `counter_updates`: finalized block hash, level, and tips count facts
    ///   used to update level indexes plus DAG block/edge counters.
    /// - `expired_hashes`: non-finalized DAG block payloads to remove.
    /// - `expired_transaction_hashes`: non-finalized transaction payloads from
    ///   expired DAG blocks that no remaining non-finalized block references.
    ///
    /// Behavior:
    /// - merges all counter updates per DAG level before writing level indexes,
    ///   so multiple finalized blocks at the same level are represented by one
    ///   canonical level set
    /// - increments persistent DAG counters once for the whole cleanup batch
    /// - deletes expired non-finalized DAG payloads in the same committed batch
    /// - deletes expired non-finalized transaction payloads in the same committed
    ///   batch without updating transaction counters, matching legacy cleanup
    pub fn apply_finalization_cleanup(
        &self,
        counter_updates: &[(H256, u64, u64)],
        expired_hashes: &[H256],
        expired_transaction_hashes: &[H256],
    ) -> Result<()> {
        if counter_updates.is_empty()
            && expired_hashes.is_empty()
            && expired_transaction_hashes.is_empty()
        {
            return Ok(());
        }

        let mut batch = self.db.create_batch();
        self.append_finalization_cleanup(
            &mut batch,
            counter_updates,
            expired_hashes,
            expired_transaction_hashes,
        )?;
        self.db.commit_batch(batch)
    }

    /// Appends DAG cleanup to the caller's finalization batch.
    pub fn append_finalization_cleanup(
        &self,
        batch: &mut <D as DbWriter>::Batch,
        counter_updates: &[(H256, u64, u64)],
        expired_hashes: &[H256],
        expired_transaction_hashes: &[H256],
    ) -> Result<()> {
        let mut level_hashes = BTreeMap::<u64, BTreeSet<H256>>::new();
        let mut edge_count_delta = 0u64;

        for (hash, level, tips_count) in counter_updates {
            if !level_hashes.contains_key(level) {
                level_hashes.insert(*level, self.hashes_at_level(*level)?.into_iter().collect());
            }
            if let Some(hashes) = level_hashes.get_mut(level) {
                hashes.insert(*hash);
            }
            edge_count_delta = edge_count_delta.wrapping_add(tips_count.wrapping_add(1));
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

        if !counter_updates.is_empty() {
            let dag_blocks_count = self
                .status_field(StatusField::DagBlkCount as u8)?
                .wrapping_add(counter_updates.len() as u64);
            let dag_edge_count = self
                .status_field(StatusField::DagEdgeCount as u8)?
                .wrapping_add(edge_count_delta);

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
            )?;
        }

        for hash in expired_hashes {
            self.db
                .batch_delete(batch, Column::DagBlocks, hash.as_bytes())?;
        }

        for hash in expired_transaction_hashes {
            self.db
                .batch_delete(batch, Column::Transactions, hash.as_bytes())?;
        }

        Ok(())
    }
}
