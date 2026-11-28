use anyhow::{Result, bail};
use ethereum_types::{H256, U256};
#[cfg(test)]
use rustaxa_types::FINAL_CHAIN_LOG_BLOOM_BYTES;
use rustaxa_types::FinalChainLogBloom;
use std::sync::Arc;

use crate::db::{DbReader, DbWriter};
use crate::{Column, StatusField};

pub(crate) const EXTERNAL_EVM_PENDING_PUBLICATION_KEY: &[u8] =
    b"rustaxa:external_evm_pending_publication";

/// Final-chain execution counters persisted with finalized block visibility.
///
/// The fields mirror C++ `StatusDbField::ExecutedBlkCount` and
/// `StatusDbField::ExecutedTrxCount`. Callers pass absolute counter values,
/// not deltas, so the repository can atomically publish block indexes,
/// Rust-owned snapshots, and legacy status counters in one database batch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FinalChainExecutionStatus {
    /// Total number of DAG blocks executed by finalized PBFT blocks.
    pub executed_dag_block_count: u64,
    /// Total number of transactions executed by finalized PBFT blocks.
    pub executed_transaction_count: u64,
}

/// Rewards-stat cache mutation committed with finalized-block visibility.
///
/// Native Rust FinalChain uses this intent to keep legacy `BlockRewardsStats`
/// cache rows in the same database batch as the finalized block header,
/// snapshots, execution counters, and `LAST_NUMBER`. A cache-current-period
/// update writes the supplied current block stats under `current_period`; a
/// clear update removes all cached interval rows after the current period has
/// reached a distribution boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FinalChainRewardsStatsUpdate<'a> {
    /// Finalized PBFT period whose rewards-stat planner produced the update.
    pub current_period: u64,
    /// Whether to persist `current_block_stats_rlp` for later distribution.
    pub cache_current_period: bool,
    /// Whether to clear every persisted rewards-stat cache row.
    pub clear_cached_stats: bool,
    /// Legacy-compatible `rewards::BlockStats` RLP for `current_period`.
    pub current_block_stats_rlp: &'a [u8],
}

mod bloom;
pub use bloom::{
    FINAL_CHAIN_BLOOM_INDEX_LEVELS, FINAL_CHAIN_BLOOM_INDEX_SIZE, FinalChainLogBloomChunk,
    FinalChainLogBloomIndexUpdate, decode_final_chain_log_bloom_chunk,
    encode_final_chain_log_bloom_chunk, final_chain_log_bloom_chunk_id,
    zero_final_chain_log_bloom_chunk,
};

/// Transaction index mutation committed with finalized-block visibility.
///
/// Each item writes the legacy finalized transaction location and receipt-by-hash
/// lookup for one transaction in the finalized block. System entries also carry
/// their canonical payload for the `system_transaction` column. The repository
/// commits these rows before `LAST_NUMBER`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FinalChainTransactionIndexUpdate<'a> {
    /// Canonical transaction hash used by both legacy indexes.
    pub transaction_hash: H256,
    /// Zero-based transaction position in the finalized block.
    pub position: u32,
    /// Whether the location points to a system transaction.
    pub is_system: bool,
    /// Canonical system transaction RLP, or `None` for regular transactions.
    pub system_transaction_rlp: Option<&'a [u8]>,
    /// Canonical legacy transaction receipt RLP.
    pub receipt_rlp: &'a [u8],
}

/// Proposal-period DAG-level boundary committed with finalized-block visibility.
///
/// The legacy DAG proposer reads this map with a seek-at-or-after lookup to
/// resolve which PBFT period owns a DAG level. External-EVM publication passes
/// the optional anchor-derived boundary here so Rust can publish the mapping
/// in the same batch as FinalChain block visibility instead of relying on a
/// separate C++ `DbStorage` write after publication.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FinalChainProposalPeriodDagLevelUpdate {
    /// Boundary DAG level stored as the column key.
    pub level: u64,
    /// Finalized PBFT period stored as the column value.
    pub period: u64,
}

/// Period-level system transaction hash list committed with block visibility.
///
/// The payload is the legacy RLP list stored in `period_system_transactions`.
/// External-EVM FinalChain publication commits this row in the same batch as
/// header, receipt, transaction-index, bloom-index, counter, and `LAST_NUMBER`
/// rows so restart and RPC readers cannot observe a finalized block whose
/// system transaction hash list is missing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FinalChainPeriodSystemTransactionsUpdate<'a> {
    /// Finalized PBFT period whose system transaction hash list is being stored.
    pub period: u64,
    /// Canonical legacy RLP list of system transaction hashes.
    pub hashes_rlp: &'a [u8],
}

/// Rust-owned external-EVM publication recovery marker.
///
/// The marker is stored in `final_chain_meta` under a Rust-prefixed key before
/// the external `StateAPI` staged-state commit is attempted. If the process
/// crashes after that commit but before FinalChain storage publication, startup
/// can load this payload, verify the external committed state descriptor, and
/// replay the Rust-owned publication batch without re-executing EVM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FinalChainExternalEvmPendingPublication<'a> {
    /// Opaque Rust consensus payload containing the publication plan and
    /// state-commit authorization facts.
    pub payload: &'a [u8],
}

pub struct FinalChainRepository<D: DbReader> {
    db: Arc<D>,
}

impl<D: DbReader> FinalChainRepository<D> {
    /// Creates a final-chain repository over the shared database handle.
    pub fn new(db: Arc<D>) -> Self {
        FinalChainRepository { db }
    }

    const DPOS_SNAPSHOT_KEY_PREFIX: &'static [u8] = b"rustaxa:dpos_snapshot:";
    const ACCOUNT_SNAPSHOT_KEY_PREFIX: &'static [u8] = b"rustaxa:account_snapshot:";
    const EXTERNAL_EVM_PENDING_PUBLICATION_KEY: &'static [u8] =
        EXTERNAL_EVM_PENDING_PUBLICATION_KEY;
    pub(crate) const CONCRETE_STATE_PAIRING_KEY: &'static [u8] =
        b"rustaxa:concrete_state_pairing:v1";

    /// Returns raw final-chain metadata payload by metadata key.
    /// C++ mapping: `DbStorage::lookup(..., Columns::final_chain_meta)`.
    pub fn meta_value(&self, key: u32) -> Result<Option<Vec<u8>>> {
        Ok(self
            .db
            .get(Column::FinalChainMeta, &key.to_le_bytes())?
            .map(|value| value.as_ref().to_vec()))
    }

    /// Returns serialized final-chain block header payload by block number.
    /// C++ mapping: `DbStorage::lookup(..., Columns::final_chain_blk_by_number)`.
    pub fn block_header_raw(&self, number: u64) -> Result<Option<Vec<u8>>> {
        Ok(self
            .db
            .get(Column::FinalChainBlkByNumber, &number.to_le_bytes())?
            .map(|value| value.as_ref().to_vec()))
    }

    /// Returns block hash bytes for a finalized block number.
    /// C++ mapping: `DbStorage::lookup(..., Columns::final_chain_blk_hash_by_number)`.
    pub fn block_hash_by_number(&self, number: u64) -> Result<Option<Vec<u8>>> {
        Ok(self
            .db
            .get(Column::FinalChainBlkHashByNumber, &number.to_le_bytes())?
            .map(|value| value.as_ref().to_vec()))
    }

    /// Returns block number bytes for a finalized block hash.
    /// C++ mapping: `DbStorage::lookup(..., Columns::final_chain_blk_number_by_hash)`.
    pub fn block_number_by_hash(&self, hash: H256) -> Result<Option<Vec<u8>>> {
        Ok(self
            .db
            .get(Column::FinalChainBlkNumberByHash, hash.as_bytes())?
            .map(|value| value.as_ref().to_vec()))
    }

    /// Returns serialized bloom chunk payload by bloom chunk identifier.
    /// C++ mapping: `DbStorage::lookup(..., Columns::final_chain_log_blooms_index)`.
    pub fn log_blooms_chunk_raw(&self, chunk_id: H256) -> Result<Option<Vec<u8>>> {
        Ok(self
            .db
            .get(Column::FinalChainLogBloomsIndex, chunk_id.as_bytes())?
            .map(|value| value.as_ref().to_vec()))
    }

    /// Returns serialized transaction receipt payload by transaction hash.
    /// C++ mapping: `DbStorage::lookup(..., Columns::final_chain_receipt_by_trx_hash)`.
    pub fn receipt_by_trx_hash(&self, trx_hash: H256) -> Result<Option<Vec<u8>>> {
        Ok(self
            .db
            .get(Column::FinalChainReceiptByTrxHash, trx_hash.as_bytes())?
            .map(|value| value.as_ref().to_vec()))
    }

    /// Returns the Rust-owned DPoS snapshot payload for a finalized block.
    ///
    /// The payload is stored in `final_chain_meta` under a Rust-prefixed key so
    /// the existing C++ `u32` metadata keys stay unchanged. This is intentionally
    /// a Rust rewrite sidecar until FinalChain persistence is fully typed.
    pub fn dpos_snapshot_raw(&self, number: u64) -> Result<Option<Vec<u8>>> {
        Ok(self
            .db
            .get(Column::FinalChainMeta, &Self::dpos_snapshot_key(number))?
            .map(|value| value.as_ref().to_vec()))
    }

    /// Returns the Rust-owned account snapshot payload for a finalized block.
    ///
    /// The payload is a Rust rewrite sidecar stored in `final_chain_meta` under
    /// a Rust-prefixed key. It is intentionally separate from legacy C++
    /// metadata keys so Rust account-state durability can advance without
    /// changing existing column-family contracts.
    pub fn account_snapshot_raw(&self, number: u64) -> Result<Option<Vec<u8>>> {
        Ok(self
            .db
            .get(Column::FinalChainMeta, &Self::account_snapshot_key(number))?
            .map(|value| value.as_ref().to_vec()))
    }

    /// Returns the pending external-EVM publication recovery marker.
    ///
    /// The payload is intentionally opaque to storage. Consensus code owns the
    /// codec and validates it against `StateAPI` restart facts before replaying
    /// publication.
    pub fn external_evm_pending_publication_raw(&self) -> Result<Option<Vec<u8>>> {
        Ok(self
            .db
            .get(
                Column::FinalChainMeta,
                Self::EXTERNAL_EVM_PENDING_PUBLICATION_KEY,
            )?
            .map(|value| value.as_ref().to_vec()))
    }

    /// Returns the opaque application-authored pairing between this Rust
    /// database and its concrete StateAPI database.
    pub fn concrete_state_pairing_raw(&self) -> Result<Option<Vec<u8>>> {
        Ok(self
            .db
            .get(Column::FinalChainMeta, Self::CONCRETE_STATE_PAIRING_KEY)?
            .map(|value| value.as_ref().to_vec()))
    }

    pub(crate) fn dpos_snapshot_key(number: u64) -> Vec<u8> {
        let mut key = Vec::with_capacity(Self::DPOS_SNAPSHOT_KEY_PREFIX.len() + 8);
        key.extend_from_slice(Self::DPOS_SNAPSHOT_KEY_PREFIX);
        key.extend_from_slice(&number.to_le_bytes());
        key
    }

    fn account_snapshot_key(number: u64) -> Vec<u8> {
        let mut key = Vec::with_capacity(Self::ACCOUNT_SNAPSHOT_KEY_PREFIX.len() + 8);
        key.extend_from_slice(Self::ACCOUNT_SNAPSHOT_KEY_PREFIX);
        key.extend_from_slice(&number.to_le_bytes());
        key
    }
}

type SnapshotRows = Vec<(u64, Vec<u8>)>;

impl<D: DbReader> FinalChainRepository<D> {
    /// Enumerates existing non-genesis DPoS sidecars through the committed head.
    /// Missing periods stay missing. Numeric ordering is independent of the
    /// little-endian physical key order; malformed matching keys are errors.
    pub fn retained_dpos_snapshots_through(&self, head: u64) -> Result<Vec<(u64, Vec<u8>)>> {
        let [rows] = self.scan_snapshot_rows([Self::DPOS_SNAPSHOT_KEY_PREFIX], head)?;
        Ok(rows)
    }

    /// Enumerates existing non-genesis account sidecars through the committed
    /// head, with the same strict key decoding as the DPoS enumeration.
    pub fn retained_account_snapshots_through(&self, head: u64) -> Result<Vec<(u64, Vec<u8>)>> {
        let [rows] = self.scan_snapshot_rows([Self::ACCOUNT_SNAPSHOT_KEY_PREFIX], head)?;
        Ok(rows)
    }

    /// Returns account and DPoS sidecars in numeric period order from one metadata scan.
    /// Genesis and periods above the head are excluded. Malformed matching keys fail.
    pub fn retained_snapshot_rows_through(&self, head: u64) -> Result<[SnapshotRows; 2]> {
        self.scan_snapshot_rows(
            [
                Self::ACCOUNT_SNAPSHOT_KEY_PREFIX,
                Self::DPOS_SNAPSHOT_KEY_PREFIX,
            ],
            head,
        )
    }

    fn scan_snapshot_rows<const N: usize>(
        &self,
        prefixes: [&[u8]; N],
        head: u64,
    ) -> Result<[SnapshotRows; N]> {
        let mut rows = std::array::from_fn(|_| Vec::new());
        for item in self.db.iter(Column::FinalChainMeta) {
            let (key, value) = item?;
            let Some((index, period)) = prefixes
                .iter()
                .enumerate()
                .find_map(|(i, prefix)| key.strip_prefix(*prefix).map(|period| (i, period)))
            else {
                continue;
            };
            let period: [u8; 8] = period
                .try_into()
                .map_err(|_| anyhow::anyhow!("invalid final-chain snapshot period key"))?;
            let period = u64::from_le_bytes(period);
            if period != 0 && period <= head {
                rows[index].push((period, value.into_vec()));
            }
        }
        for group in &mut rows {
            group.sort_unstable_by_key(|(period, _)| *period);
        }
        Ok(rows)
    }
}

impl<D: DbReader + DbWriter> FinalChainRepository<D> {
    /// Persists the external-EVM pending publication marker.
    ///
    /// This write is separate from the later block-publication batch because it
    /// must be durable before `StateAPI::transition_state_commit()` is called.
    pub fn write_external_evm_pending_publication(
        &self,
        marker: FinalChainExternalEvmPendingPublication<'_>,
    ) -> Result<()> {
        let mut batch = self.db.create_batch();
        self.db.batch_put(
            &mut batch,
            Column::FinalChainMeta,
            Self::EXTERNAL_EVM_PENDING_PUBLICATION_KEY,
            marker.payload,
        )?;
        self.db.commit_batch_with_sync(batch, true)
    }

    /// Deletes the external-EVM pending publication marker.
    pub fn delete_external_evm_pending_publication(&self) -> Result<()> {
        self.db.delete(
            Column::FinalChainMeta,
            Self::EXTERNAL_EVM_PENDING_PUBLICATION_KEY,
        )
    }

    /// Durably records the exact concrete database pairing before execution
    /// may stage a publication marker.
    pub fn write_concrete_state_pairing(&self, payload: &[u8]) -> Result<()> {
        let mut batch = self.db.create_batch();
        self.db.batch_put(
            &mut batch,
            Column::FinalChainMeta,
            Self::CONCRETE_STATE_PAIRING_KEY,
            payload,
        )?;
        self.db.commit_batch_with_sync(batch, true)
    }

    pub(super) fn write_transaction_index_update(
        &self,
        block_number: u64,
        batch: &mut D::Batch,
        update: FinalChainTransactionIndexUpdate<'_>,
    ) -> Result<()> {
        let mut location = rlp::RlpStream::new_list(2 + usize::from(update.is_system));
        location.append(&block_number);
        location.append(&update.position);
        if update.is_system {
            location.append(&update.is_system);
        }
        self.db.batch_put(
            batch,
            Column::TrxPeriod,
            update.transaction_hash.as_bytes(),
            location.out().as_ref(),
        )?;
        if let Some(transaction_rlp) = update.system_transaction_rlp {
            if !update.is_system {
                bail!("regular final-chain transaction cannot carry a system transaction payload");
            }
            if transaction_rlp.is_empty() {
                bail!("system final-chain transaction cannot carry an empty canonical payload");
            }
            use tiny_keccak::{Hasher, Keccak};
            let mut hasher = Keccak::v256();
            hasher.update(transaction_rlp);
            let mut canonical_hash = [0u8; 32];
            hasher.finalize(&mut canonical_hash);
            if canonical_hash != update.transaction_hash.0 {
                bail!("system final-chain transaction payload hash does not match its index key");
            }
            self.db.batch_put(
                batch,
                Column::SystemTransaction,
                update.transaction_hash.as_bytes(),
                transaction_rlp,
            )?;
        } else if update.is_system {
            bail!("system final-chain transaction is missing its canonical payload");
        }
        self.db.batch_put(
            batch,
            Column::FinalChainReceiptByTrxHash,
            update.transaction_hash.as_bytes(),
            update.receipt_rlp,
        )
    }

    /// Persists the raw FinalChain lookup rows used by storage conformance fixtures.
    ///
    /// Inputs are already legacy-compatible encoded bytes for the metadata value,
    /// stored block header, transaction receipt, log-bloom chunk, and
    /// receipt-by-period row. The method commits every row in one native Rust
    /// storage batch so conformance setup no longer needs a CXX-visible generic
    /// batch registry. It is intentionally narrow: production FinalChain
    /// publication should continue using typed block-publication writers.
    #[allow(clippy::too_many_arguments)]
    pub fn write_conformance_lookup_rows(
        &self,
        meta_key: u32,
        meta_value: &[u8],
        block_number: u64,
        block_hash: H256,
        block_header_rlp: &[u8],
        receipt_hash: H256,
        receipt_rlp: &[u8],
        blooms_chunk: H256,
        blooms_rlp: &[u8],
        receipt_period: u64,
        receipts_rlp: &[u8],
    ) -> Result<()> {
        let mut batch = self.db.create_batch();
        self.db.batch_put(
            &mut batch,
            Column::FinalChainMeta,
            &meta_key.to_le_bytes(),
            meta_value,
        )?;
        self.db.batch_put(
            &mut batch,
            Column::FinalChainBlkByNumber,
            &block_number.to_le_bytes(),
            block_header_rlp,
        )?;
        self.db.batch_put(
            &mut batch,
            Column::FinalChainBlkHashByNumber,
            &block_number.to_le_bytes(),
            block_hash.as_bytes(),
        )?;
        self.db.batch_put(
            &mut batch,
            Column::FinalChainBlkNumberByHash,
            block_hash.as_bytes(),
            &block_number.to_le_bytes(),
        )?;
        self.db.batch_put(
            &mut batch,
            Column::FinalChainReceiptByTrxHash,
            receipt_hash.as_bytes(),
            receipt_rlp,
        )?;
        self.db.batch_put(
            &mut batch,
            Column::FinalChainLogBloomsIndex,
            blooms_chunk.as_bytes(),
            blooms_rlp,
        )?;
        self.db.batch_put(
            &mut batch,
            Column::FinalChainReceiptByPeriod,
            &receipt_period.to_le_bytes(),
            receipts_rlp,
        )?;
        self.db.commit_batch(batch)
    }
}

mod publication;
pub use publication::FinalChainBlockPublication;

#[cfg(test)]
mod tests;
