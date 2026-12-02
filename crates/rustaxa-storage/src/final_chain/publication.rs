//! Finalized block index pruning and atomic publication batches.

use super::*;

/// One FinalChain block and the rows that become visible with its head number.
/// All payloads are borrowed canonical database bytes. Omitted sidecars leave
/// the corresponding rows unchanged. Preparation validates dependent indexes
/// before the caller can commit any part of the batch.
pub struct FinalChainBlockPublication<'a> {
    /// Finalized block number used for forward indexes and head metadata.
    pub number: u64,
    /// Canonical block hash used for the reverse index.
    pub hash: H256,
    /// Stored block header, including the legacy header representation.
    pub stored_header_rlp: &'a [u8],
    /// Encoded receipts for this block in transaction order.
    pub receipts_rlp: &'a [u8],
    /// Native DPoS state at this block, when available.
    pub dpos_snapshot_rlp: Option<&'a [u8]>,
    /// Native account state at this block, when available.
    pub account_snapshot_rlp: Option<&'a [u8]>,
    /// Absolute DAG and transaction execution counters after this block.
    pub execution_status: Option<FinalChainExecutionStatus>,
    /// Rewards statistics to cache or clear with this block.
    pub rewards_stats_update: Option<FinalChainRewardsStatsUpdate<'a>>,
    /// Log bloom index changes for this block.
    pub log_bloom_index_update: Option<FinalChainLogBloomIndexUpdate<'a>>,
    /// Transaction locations, receipts and system payloads in block order.
    pub transaction_index_updates: &'a [FinalChainTransactionIndexUpdate<'a>],
    /// System transaction hashes for this block.
    pub period_system_transactions_update: Option<FinalChainPeriodSystemTransactionsUpdate<'a>>,
    /// Proposal-period boundary for this block.
    pub proposal_period_dag_level_update: Option<FinalChainProposalPeriodDagLevelUpdate>,
    /// Clear the pending external EVM recovery marker in the same batch.
    pub clear_pending_publication: bool,
}

impl<'a> FinalChainBlockPublication<'a> {
    /// Creates a header and receipt publication with no optional row changes.
    pub fn new(
        number: u64,
        hash: H256,
        stored_header_rlp: &'a [u8],
        receipts_rlp: &'a [u8],
    ) -> Self {
        Self {
            number,
            hash,
            stored_header_rlp,
            receipts_rlp,
            dpos_snapshot_rlp: None,
            account_snapshot_rlp: None,
            execution_status: None,
            rewards_stats_update: None,
            log_bloom_index_update: None,
            transaction_index_updates: &[],
            period_system_transactions_update: None,
            proposal_period_dag_level_update: None,
            clear_pending_publication: false,
        }
    }
}

impl<D: DbReader + DbWriter> FinalChainRepository<D> {
    /// Atomically removes block lookup rows below `first_to_keep`.
    ///
    /// Missing rows terminate the backwards walk, block zero is retained, and
    /// unrelated receipts, snapshots, and head metadata remain unchanged. The
    /// returned count is the number of removed index triples.
    pub fn prune_block_indexes_before(&self, first_to_keep: u64) -> Result<u64> {
        let mut batch = self.db.create_batch();
        let mut removed = 0u64;
        let mut number = first_to_keep.saturating_sub(1);
        while number > 0 {
            let Some(hash) = self.block_hash_by_number(number)? else {
                break;
            };
            self.db.batch_delete(
                &mut batch,
                Column::FinalChainBlkByNumber,
                &number.to_le_bytes(),
            )?;
            self.db.batch_delete(
                &mut batch,
                Column::FinalChainBlkHashByNumber,
                &number.to_le_bytes(),
            )?;
            self.db
                .batch_delete(&mut batch, Column::FinalChainBlkNumberByHash, &hash)?;
            removed += 1;
            number -= 1;
        }
        self.db.commit_batch(batch)?;
        Ok(removed)
    }

    /// Persists a finalized block header and its lookup indexes atomically.
    ///
    /// C++ mapping: the final-chain portions of `FinalChain::appendBlock`.
    pub fn write_block_header(
        &self,
        number: u64,
        hash: H256,
        stored_header_rlp: &[u8],
        receipts_rlp: &[u8],
    ) -> Result<()> {
        self.write_block(FinalChainBlockPublication::new(
            number,
            hash,
            stored_header_rlp,
            receipts_rlp,
        ))
    }

    /// Persists a finalized block header, lookup indexes, optional Rust-owned
    /// DPoS snapshot, optional Rust-owned account snapshot, and LAST_NUMBER in
    /// one database batch.
    ///
    /// LAST_NUMBER is written after the sidecar snapshot records, so a committed
    /// finalized block number is never made visible without the Rust snapshot
    /// payloads supplied by the caller. Callers may pass `None` for a snapshot
    /// only when that snapshot is intentionally not available for the block.
    pub fn write_block_header_with_snapshots(
        &self,
        number: u64,
        hash: H256,
        stored_header_rlp: &[u8],
        receipts_rlp: &[u8],
        dpos_snapshot_rlp: Option<&[u8]>,
        account_snapshot_rlp: Option<&[u8]>,
    ) -> Result<()> {
        self.write_block(FinalChainBlockPublication {
            dpos_snapshot_rlp,
            account_snapshot_rlp,
            ..FinalChainBlockPublication::new(number, hash, stored_header_rlp, receipts_rlp)
        })
    }

    /// Commits the block and all supplied sidecars in one database batch.
    /// A preparation or commit error leaves the old block visibility intact.
    pub fn write_block(&self, block: FinalChainBlockPublication<'_>) -> Result<()> {
        self.db.commit_batch(self.prepare_block(block)?)
    }

    /// Stages block indexes, optional sidecars and the head number in one new
    /// batch. Returns a validation or database error without committing rows.
    /// The caller can append more writes before the atomic commit.
    pub fn prepare_block(&self, block: FinalChainBlockPublication<'_>) -> Result<D::Batch> {
        let number = block.number;
        const DB_META_LAST_NUMBER: u32 = 1;

        let mut batch = self.db.create_batch();
        self.db.batch_put(
            &mut batch,
            Column::FinalChainBlkByNumber,
            &number.to_le_bytes(),
            block.stored_header_rlp,
        )?;
        self.db.batch_put(
            &mut batch,
            Column::FinalChainReceiptByPeriod,
            &number.to_le_bytes(),
            block.receipts_rlp,
        )?;
        self.db.batch_put(
            &mut batch,
            Column::FinalChainBlkHashByNumber,
            &number.to_le_bytes(),
            block.hash.as_bytes(),
        )?;
        self.db.batch_put(
            &mut batch,
            Column::FinalChainBlkNumberByHash,
            block.hash.as_bytes(),
            &number.to_le_bytes(),
        )?;
        if let Some(dpos_snapshot_rlp) = block.dpos_snapshot_rlp {
            self.db.batch_put(
                &mut batch,
                Column::FinalChainMeta,
                &Self::dpos_snapshot_key(number),
                dpos_snapshot_rlp,
            )?;
        }
        if let Some(account_snapshot_rlp) = block.account_snapshot_rlp {
            self.db.batch_put(
                &mut batch,
                Column::FinalChainMeta,
                &Self::account_snapshot_key(number),
                account_snapshot_rlp,
            )?;
        }
        if let Some(execution_status) = block.execution_status {
            self.db.batch_put(
                &mut batch,
                Column::Status,
                &[StatusField::ExecutedBlkCount as u8],
                &execution_status.executed_dag_block_count.to_le_bytes(),
            )?;
            self.db.batch_put(
                &mut batch,
                Column::Status,
                &[StatusField::ExecutedTrxCount as u8],
                &execution_status.executed_transaction_count.to_le_bytes(),
            )?;
        }
        if let Some(update) = block.rewards_stats_update {
            if update.cache_current_period && update.clear_cached_stats {
                bail!("final-chain rewards stats update cannot both cache and clear");
            }
            if update.cache_current_period && update.current_block_stats_rlp.is_empty() {
                bail!("final-chain rewards stats update is missing current block stats RLP");
            }
            if update.clear_cached_stats {
                for item in self.db.iter(Column::BlockRewardsStats) {
                    let (key, _) = item?;
                    self.db
                        .batch_delete(&mut batch, Column::BlockRewardsStats, &key)?;
                }
            } else if update.cache_current_period {
                self.db.batch_put(
                    &mut batch,
                    Column::BlockRewardsStats,
                    &update.current_period.to_le_bytes(),
                    update.current_block_stats_rlp,
                )?;
            }
        }
        if let Some(update) = block.log_bloom_index_update {
            self.write_log_bloom_index_update(&mut batch, update)?;
        }
        for update in block.transaction_index_updates {
            self.write_transaction_index_update(number, &mut batch, *update)?;
        }
        if let Some(update) = block.period_system_transactions_update {
            if update.period != number {
                bail!(
                    "final-chain period system transaction update period {} does not match block number {number}",
                    update.period
                );
            }
            self.db.batch_put(
                &mut batch,
                Column::PeriodSystemTransactions,
                &update.period.to_le_bytes(),
                update.hashes_rlp,
            )?;
        }
        if let Some(update) = block.proposal_period_dag_level_update {
            if update.period != number {
                bail!(
                    "final-chain proposal-period DAG-level update period {} does not match block number {number}",
                    update.period
                );
            }
            self.db.batch_put(
                &mut batch,
                Column::ProposalPeriodLevelsMap,
                &update.level.to_le_bytes(),
                &update.period.to_le_bytes(),
            )?;
        }
        if block.clear_pending_publication {
            self.db.batch_delete(
                &mut batch,
                Column::FinalChainMeta,
                Self::EXTERNAL_EVM_PENDING_PUBLICATION_KEY,
            )?;
        }
        self.db.batch_put(
            &mut batch,
            Column::FinalChainMeta,
            &DB_META_LAST_NUMBER.to_le_bytes(),
            &number.to_le_bytes(),
        )?;
        Ok(batch)
    }
}
