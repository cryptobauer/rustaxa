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
        let edge_count_delta = self.append_level_hashes(batch, counter_updates)?;

        if !counter_updates.is_empty() {
            let dag_blocks_count = self
                .status_field(StatusField::DagBlkCount as u8)?
                .wrapping_add(counter_updates.len() as u64);
            let dag_edge_count = self
                .status_field(StatusField::DagEdgeCount as u8)?
                .wrapping_add(edge_count_delta);

            self.write_status_counts_in_batch(batch, dag_blocks_count, dag_edge_count)?;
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
