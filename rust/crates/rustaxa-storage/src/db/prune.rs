//! Atomic pruning of finalized light-node history and its reverse indexes.

use super::*;
use rustaxa_types::keccak256;

const PBFT_BLOCK_POS_IN_PERIOD_DATA: usize = 0;
const DAG_BLOCKS_POS_IN_PERIOD_DATA: usize = 2;
const TRANSACTIONS_POS_IN_PERIOD_DATA: usize = 3;

#[derive(Debug)]
struct FinalizedPeriodIndexKeys {
    pbft_block: [u8; 32],
    dag_blocks: Vec<[u8; 32]>,
    transactions: Vec<[u8; 32]>,
}

/// Checks each list payload through its last byte. The RLP iterator treats
/// an incomplete child as the end of a list, which would omit index keys.
fn validate_period_rlp(bytes: &[u8]) -> Result<()> {
    let root = rlp::Rlp::new(bytes);
    anyhow::ensure!(
        root.payload_info()?.total() == bytes.len(),
        "LIGHT_HISTORY_PRUNE_TRAILING_PERIOD_DATA"
    );
    let mut siblings = Vec::new();
    let mut remaining = root.data()?;
    loop {
        if remaining.is_empty() {
            let Some(next) = siblings.pop() else {
                return Ok(());
            };
            remaining = next;
            continue;
        }
        let item = rlp::Rlp::new(remaining);
        let info = item.payload_info()?;
        // payload_info checks both length overflow and the available bytes.
        let (child, rest) = remaining.split_at(info.total());
        if item.is_list() && info.value_len != 0 {
            if !rest.is_empty() {
                siblings.push(rest);
            }
            remaining = &child[info.header_len..];
        } else {
            remaining = rest;
        }
    }
}

/// Extracts the exact reverse-index keys owned by one canonical `PeriodData` row.
///
/// The decoder hashes the canonical PBFT block and transaction RLP children and
/// reconstructs canonical DAG blocks from their compact finalized bundle before
/// hashing. Malformed input fails before the caller commits its pruning batch.
fn finalized_period_index_keys(period_data: &[u8]) -> Result<FinalizedPeriodIndexKeys> {
    validate_period_rlp(period_data)?;
    let period_data = rlp::Rlp::new(period_data);
    let field_count = period_data.item_count()?;
    if field_count != 4 && field_count != 5 {
        return Err(StorageError::Read(
            "LIGHT_HISTORY_PRUNE_INVALID_PERIOD_DATA_FIELD_COUNT".into(),
        )
        .into());
    }
    let pbft_block = period_data.at(PBFT_BLOCK_POS_IN_PERIOD_DATA)?;
    let dag_bundle = period_data.at(DAG_BLOCKS_POS_IN_PERIOD_DATA)?;
    let transactions = period_data.at(TRANSACTIONS_POS_IN_PERIOD_DATA)?;

    let dag_blocks = if dag_bundle.is_empty() {
        Vec::new()
    } else {
        let compact_blocks = dag_bundle.at(2)?;
        let bundle = FinalizedDagBlockBundleRlp::new(dag_bundle.as_raw());
        (0..compact_blocks.item_count()?)
            .map(|position| {
                bundle
                    .canonical_block_rlp(position)
                    .map(|rlp| keccak256(&rlp).0)
            })
            .collect::<Result<Vec<_>>>()?
    };
    let transactions = (0..transactions.item_count()?)
        .map(|position| {
            transactions
                .at(position)
                .map(|rlp| keccak256(rlp.as_raw()).0)
        })
        .collect::<std::result::Result<Vec<_>, _>>()?;

    Ok(FinalizedPeriodIndexKeys {
        pbft_block: keccak256(pbft_block.as_raw()).0,
        dag_blocks,
        transactions,
    })
}

/// Exact native storage task for pruning finalized light-node history.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LightHistoryPruneRequest {
    /// Finalized periods strictly below this value are removed from bulk history columns.
    pub end_period_exclusive: u64,
    /// DAG level keys strictly below this value are removed.
    pub first_retained_dag_level: u64,
    /// Selects incremental cleanup semantics used during live finalization.
    pub live_cleanup: bool,
    /// Number of recent periods whose transaction/DAG/PBFT reverse indexes remain available.
    pub non_block_periods_to_keep: u64,
}

/// Result of one atomic native light-history pruning task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LightHistoryPruneReport {
    /// True when at least one durable key was selected and deleted.
    pub changed: bool,
    /// Exclusive finalized-period cutoff applied by the task.
    pub end_period_exclusive: u64,
    /// First retained DAG level applied by the task.
    pub first_retained_dag_level: u64,
    /// True when the non-live rebuild policy retained only the configured recent reverse indexes.
    pub rebuilt_secondary_indexes: bool,
}

impl Storage {
    /// Atomically removes finalized light-node history below explicit period and DAG-level cutoffs.
    ///
    /// The operation owns the complete RocksDB batch, including bulk period rows and their transaction,
    /// DAG, PBFT, and receipt reverse indexes. It retains the genesis lambda and the closest lambda
    /// checkpoint at or before the period cutoff. Level zero leaves DAG-level indexes intact. A retry
    /// with the same cutoffs is idempotent and reports `changed = false` after the first successful commit.
    pub fn prune_light_history(
        &self,
        request: LightHistoryPruneRequest,
    ) -> Result<LightHistoryPruneReport> {
        let _mutation = self.mutation_coordinator().begin_mutation()?;
        let _guard = self
            .light_history_prune_lock
            .lock()
            .map_err(|_| StorageError::Read("LIGHT_HISTORY_PRUNE_LOCK_POISONED".into()))?;
        let Some(first_period_entry) = self.iter(Column::PeriodData).next() else {
            return Ok(LightHistoryPruneReport {
                changed: false,
                end_period_exclusive: request.end_period_exclusive,
                first_retained_dag_level: request.first_retained_dag_level,
                rebuilt_secondary_indexes: false,
            });
        };
        let (first_period_key, _) = first_period_entry?;
        let first_period =
            u64::from_le_bytes(first_period_key.as_ref().try_into().map_err(|_| {
                StorageError::Read("LIGHT_HISTORY_PRUNE_INVALID_PERIOD_DATA_KEY".into())
            })?);
        if first_period >= request.end_period_exclusive {
            return Ok(LightHistoryPruneReport {
                changed: false,
                end_period_exclusive: request.end_period_exclusive,
                first_retained_dag_level: request.first_retained_dag_level,
                rebuilt_secondary_indexes: false,
            });
        }
        let rebuild_secondary_indexes = !request.live_cleanup
            && request.end_period_exclusive.saturating_sub(first_period)
                > request.non_block_periods_to_keep.saturating_mul(2);
        let secondary_cutoff = if rebuild_secondary_indexes {
            request
                .end_period_exclusive
                .saturating_sub(request.non_block_periods_to_keep)
        } else {
            request.end_period_exclusive
        };

        let mut batch = self.create_write_batch();
        let changed = true;
        let decode_u64 = |bytes: &[u8], label: &str| -> Result<u64> {
            let bytes: [u8; 8] = bytes.try_into().map_err(|_| {
                StorageError::Read(format!("LIGHT_HISTORY_PRUNE_INVALID_{label}_KEY"))
            })?;
            Ok(u64::from_le_bytes(bytes))
        };

        if !rebuild_secondary_indexes {
            // Live cleanup and short offline cuts read only the deleted PeriodData
            // prefix and derive exact reverse-index keys from its canonical bytes.
            for entry in self.iter(Column::PeriodData) {
                let (period_key, period_data) = entry?;
                let period = decode_u64(&period_key, Column::PeriodData.name())?;
                if period >= request.end_period_exclusive {
                    break;
                }
                let keys = finalized_period_index_keys(&period_data)?;
                self.batch_delete_raw(&mut batch, Column::PbftBlockPeriod, &keys.pbft_block)?;
                for hash in keys.dag_blocks {
                    self.batch_delete_raw(&mut batch, Column::DagBlockPeriod, &hash)?;
                }
                for hash in keys.transactions {
                    self.batch_delete_raw(&mut batch, Column::TrxPeriod, &hash)?;
                    self.batch_delete_raw(&mut batch, Column::FinalChainReceiptByTrxHash, &hash)?;
                }
            }
        }

        for column in [
            Column::PeriodData,
            Column::PillarBlock,
            Column::FinalChainReceiptByPeriod,
        ] {
            self.batch_delete_range_raw(
                &mut batch,
                column,
                &first_period.to_le_bytes(),
                &request.end_period_exclusive.to_le_bytes(),
            )?;
        }
        if let Some((key, _)) = self.db.get_at_or_before(
            Column::PeriodLambda,
            &request.end_period_exclusive.to_le_bytes(),
        )? {
            let checkpoint = decode_u64(&key, Column::PeriodLambda.name())?;
            if checkpoint > request.end_period_exclusive {
                return Err(StorageError::Read(
                    "LIGHT_HISTORY_PRUNE_PERIOD_LAMBDA_OUTSIDE_CUTOFF".into(),
                )
                .into());
            }
            if checkpoint > 1 {
                self.batch_delete_range_raw(
                    &mut batch,
                    Column::PeriodLambda,
                    &1_u64.to_le_bytes(),
                    &key,
                )?;
            }
        }
        if request.first_retained_dag_level > 0 {
            self.batch_delete_range_raw(
                &mut batch,
                Column::DagBlocksLevel,
                &0_u64.to_le_bytes(),
                &request.first_retained_dag_level.to_le_bytes(),
            )?;
        }

        let mut retained_transaction_hashes = std::collections::HashSet::new();
        if rebuild_secondary_indexes {
            for entry in self.iter(Column::PbftBlockPeriod) {
                let (key, value) = entry?;
                if decode_u64(&value, Column::PbftBlockPeriod.name())? < secondary_cutoff {
                    self.batch_delete_raw(&mut batch, Column::PbftBlockPeriod, &key)?;
                }
            }
            for column in [Column::TrxPeriod, Column::DagBlockPeriod] {
                for entry in self.iter(column) {
                    let (key, value) = entry?;
                    let period: u64 = rlp::Rlp::new(&value).val_at(0).map_err(|error| {
                        StorageError::Read(format!(
                            "LIGHT_HISTORY_PRUNE_INVALID_{}_VALUE: {error}",
                            column.name()
                        ))
                    })?;
                    if period < secondary_cutoff {
                        self.batch_delete_raw(&mut batch, column, &key)?;
                    } else if column == Column::TrxPeriod {
                        retained_transaction_hashes.insert(key.to_vec());
                    }
                }
            }
            for entry in self.iter(Column::FinalChainReceiptByTrxHash) {
                let (key, _) = entry?;
                if !retained_transaction_hashes.contains(key.as_ref()) {
                    self.batch_delete_raw(&mut batch, Column::FinalChainReceiptByTrxHash, &key)?;
                }
            }
        }

        self.commit_write_batch_with_sync(batch, false)?;
        Ok(LightHistoryPruneReport {
            changed,
            end_period_exclusive: request.end_period_exclusive,
            first_retained_dag_level: request.first_retained_dag_level,
            rebuilt_secondary_indexes: rebuild_secondary_indexes,
        })
    }
}
