//! Finalized block index pruning and atomic publication batches.

use super::*;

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
        self.write_block_header_with_dpos_snapshot(
            number,
            hash,
            stored_header_rlp,
            receipts_rlp,
            None,
        )
    }

    /// Persists a finalized block header, its lookup indexes, and an optional
    /// Rust-owned DPoS snapshot atomically.
    pub fn write_block_header_with_dpos_snapshot(
        &self,
        number: u64,
        hash: H256,
        stored_header_rlp: &[u8],
        receipts_rlp: &[u8],
        dpos_snapshot_rlp: Option<&[u8]>,
    ) -> Result<()> {
        self.write_block_header_with_snapshots(
            number,
            hash,
            stored_header_rlp,
            receipts_rlp,
            dpos_snapshot_rlp,
            None,
        )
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
        self.write_block_header_with_snapshots_and_execution_status(
            number,
            hash,
            stored_header_rlp,
            receipts_rlp,
            dpos_snapshot_rlp,
            account_snapshot_rlp,
            None,
        )
    }

    /// Persists a finalized block header, lookup indexes, Rust-owned snapshots,
    /// optional execution counters, and LAST_NUMBER in one database batch.
    ///
    /// Inputs are the finalized block number and hash, stored-header and
    /// receipt RLP payloads, optional Rust snapshot payloads, and optional
    /// absolute execution counters. Outputs are durable database records only.
    /// LAST_NUMBER remains the final write in the batch, so a committed block is
    /// never visible without the supplied snapshot payloads and status counters.
    #[allow(clippy::too_many_arguments)]
    pub fn write_block_header_with_snapshots_and_execution_status(
        &self,
        number: u64,
        hash: H256,
        stored_header_rlp: &[u8],
        receipts_rlp: &[u8],
        dpos_snapshot_rlp: Option<&[u8]>,
        account_snapshot_rlp: Option<&[u8]>,
        execution_status: Option<FinalChainExecutionStatus>,
    ) -> Result<()> {
        self.write_block_header_with_snapshots_execution_status_and_rewards_stats(
            number,
            hash,
            stored_header_rlp,
            receipts_rlp,
            dpos_snapshot_rlp,
            account_snapshot_rlp,
            execution_status,
            None,
            None,
            &[],
            None,
            None,
            false,
        )
    }

    /// Persists finalized-block state, optional rewards-stat cache mutation,
    /// and optional log-bloom index mutation in one batch.
    ///
    /// Inputs match `write_block_header_with_snapshots_and_execution_status`
    /// with additional rewards-stat, log-bloom index, transaction-index, and
    /// period system transaction intents. If supplied, all mutations are
    /// committed before `LAST_NUMBER`, so startup cannot observe the new
    /// finalized head without the corresponding native cache, bloom-index
    /// state, transaction indexes, and period system transaction hash list.
    #[allow(clippy::too_many_arguments)]
    pub fn write_block_header_with_snapshots_execution_status_and_rewards_stats(
        &self,
        number: u64,
        hash: H256,
        stored_header_rlp: &[u8],
        receipts_rlp: &[u8],
        dpos_snapshot_rlp: Option<&[u8]>,
        account_snapshot_rlp: Option<&[u8]>,
        execution_status: Option<FinalChainExecutionStatus>,
        rewards_stats_update: Option<FinalChainRewardsStatsUpdate<'_>>,
        log_bloom_index_update: Option<FinalChainLogBloomIndexUpdate<'_>>,
        transaction_index_updates: &[FinalChainTransactionIndexUpdate<'_>],
        period_system_transactions_update: Option<FinalChainPeriodSystemTransactionsUpdate<'_>>,
        proposal_period_dag_level_update: Option<FinalChainProposalPeriodDagLevelUpdate>,
        external_evm_pending_publication_clear: bool,
    ) -> Result<()> {
        let batch = self.prepare_block_header_with_snapshots_execution_status_and_rewards_stats(
            number,
            hash,
            stored_header_rlp,
            receipts_rlp,
            dpos_snapshot_rlp,
            account_snapshot_rlp,
            execution_status,
            rewards_stats_update,
            log_bloom_index_update,
            transaction_index_updates,
            period_system_transactions_update,
            proposal_period_dag_level_update,
            external_evm_pending_publication_clear,
        )?;
        self.db.commit_batch(batch)
    }

    /// Prepares the existing complete publication batch without writing.
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_block_header_with_snapshots_execution_status_and_rewards_stats(
        &self,
        number: u64,
        hash: H256,
        stored_header_rlp: &[u8],
        receipts_rlp: &[u8],
        dpos_snapshot_rlp: Option<&[u8]>,
        account_snapshot_rlp: Option<&[u8]>,
        execution_status: Option<FinalChainExecutionStatus>,
        rewards_stats_update: Option<FinalChainRewardsStatsUpdate<'_>>,
        log_bloom_index_update: Option<FinalChainLogBloomIndexUpdate<'_>>,
        transaction_index_updates: &[FinalChainTransactionIndexUpdate<'_>],
        period_system_transactions_update: Option<FinalChainPeriodSystemTransactionsUpdate<'_>>,
        proposal_period_dag_level_update: Option<FinalChainProposalPeriodDagLevelUpdate>,
        external_evm_pending_publication_clear: bool,
    ) -> Result<D::Batch> {
        const DB_META_LAST_NUMBER: u32 = 1;

        let mut batch = self.db.create_batch();
        self.db.batch_put(
            &mut batch,
            Column::FinalChainBlkByNumber,
            &number.to_le_bytes(),
            stored_header_rlp,
        )?;
        self.db.batch_put(
            &mut batch,
            Column::FinalChainReceiptByPeriod,
            &number.to_le_bytes(),
            receipts_rlp,
        )?;
        self.db.batch_put(
            &mut batch,
            Column::FinalChainBlkHashByNumber,
            &number.to_le_bytes(),
            hash.as_bytes(),
        )?;
        self.db.batch_put(
            &mut batch,
            Column::FinalChainBlkNumberByHash,
            hash.as_bytes(),
            &number.to_le_bytes(),
        )?;
        if let Some(dpos_snapshot_rlp) = dpos_snapshot_rlp {
            self.db.batch_put(
                &mut batch,
                Column::FinalChainMeta,
                &Self::dpos_snapshot_key(number),
                dpos_snapshot_rlp,
            )?;
        }
        if let Some(account_snapshot_rlp) = account_snapshot_rlp {
            self.db.batch_put(
                &mut batch,
                Column::FinalChainMeta,
                &Self::account_snapshot_key(number),
                account_snapshot_rlp,
            )?;
        }
        if let Some(execution_status) = execution_status {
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
        if let Some(update) = rewards_stats_update {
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
        if let Some(update) = log_bloom_index_update {
            self.write_log_bloom_index_update(&mut batch, update)?;
        }
        for update in transaction_index_updates {
            self.write_transaction_index_update(number, &mut batch, *update)?;
        }
        if let Some(update) = period_system_transactions_update {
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
        if let Some(update) = proposal_period_dag_level_update {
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
        if external_evm_pending_publication_clear {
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
