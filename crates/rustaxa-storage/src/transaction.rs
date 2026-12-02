use anyhow::Result;
use ethereum_types::H256;
use std::sync::Arc;

use crate::Column;
use crate::StorageError;
use crate::db::{DbReader, DbWriter};

const TRANSACTIONS_POS_IN_PERIOD_DATA: usize = 3;

/// Location of a finalized transaction in the legacy `trx_period` index.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct StoredTransactionLocation {
    /// Finalized period containing the transaction.
    pub period: u64,
    /// Transaction position within that period.
    pub position: u32,
    /// True when the payload is stored in the system transaction column.
    pub is_system: bool,
}

/// Identifies the first invalid field in a legacy transaction location.
#[derive(Debug, thiserror::Error)]
#[error("{field}: {source}")]
pub struct TransactionLocationError {
    /// Stable field name used in caller-specific error messages.
    pub field: &'static str,
    /// Original RLP error for the invalid field.
    #[source]
    pub source: rlp::DecoderError,
}

impl StoredTransactionLocation {
    /// Reads period and position first. Only a three-item list carries a flag.
    pub fn decode(bytes: &[u8]) -> Result<Self, TransactionLocationError> {
        let location = rlp::Rlp::new(bytes);
        let field_error = |field| move |source| TransactionLocationError { field, source };
        let period = location.val_at(0).map_err(field_error("PERIOD"))?;
        let position = location.val_at(1).map_err(field_error("POSITION"))?;
        let is_system = location.item_count().map_err(field_error("SHAPE"))? == 3
            && location.val_at(2).map_err(field_error("SYSTEM_FLAG"))?;
        Ok(Self {
            period,
            position,
            is_system,
        })
    }
}

impl rlp::Encodable for StoredTransactionLocation {
    /// Writes the legacy two-field location, with a third field for a system transaction.
    fn rlp_append(&self, stream: &mut rlp::RlpStream) {
        stream.begin_list(2 + usize::from(self.is_system));
        stream.append(&self.period);
        stream.append(&self.position);
        if self.is_system {
            stream.append(&true);
        }
    }
}

pub struct TransactionRepository<D: DbReader> {
    db: Arc<D>,
}

impl<D: DbReader> TransactionRepository<D> {
    /// Creates a transaction repository over the shared database handle.
    pub fn new(db: Arc<D>) -> Self {
        TransactionRepository { db }
    }

    /// Returns true when transaction data exists in either pending transaction
    /// storage or the finalized transaction index.
    /// C++ mapping: `DbStorage::transactionInDb(trx_hash_t const&)`.
    pub fn exists(&self, trx_hash: H256) -> Result<bool> {
        // Check potentially non-finalized transactions first.
        if self.db.exist(Column::Transactions, trx_hash.as_bytes())? {
            return Ok(true);
        }

        // Check finalized transaction index.
        self.db.exist(Column::TrxPeriod, trx_hash.as_bytes())
    }

    /// Returns true when transaction hash is indexed as finalized.
    /// C++ mapping: `DbStorage::transactionFinalized(trx_hash_t const&)`.
    pub fn finalized(&self, trx_hash: H256) -> Result<bool> {
        self.db.exist(Column::TrxPeriod, trx_hash.as_bytes())
    }

    /// Returns serialized transaction location entry containing period, position,
    /// and optional system-transaction marker.
    /// C++ mapping: `DbStorage::getTransactionLocation(trx_hash_t const&) const`.
    pub fn location_rlp(&self, trx_hash: H256) -> Result<Option<Vec<u8>>> {
        Ok(self
            .db
            .get(Column::TrxPeriod, trx_hash.as_bytes())?
            .map(|value| value.as_ref().to_vec()))
    }

    /// Returns pending transaction payload by hash when it exists in the
    /// non-finalized transaction column.
    /// C++ mapping: `DbStorage::getTransaction(trx_hash_t const&) const` (pending branch).
    pub fn rlp(&self, trx_hash: H256) -> Result<Option<Vec<u8>>> {
        Ok(self
            .db
            .get(Column::Transactions, trx_hash.as_bytes())?
            .map(|value| value.as_ref().to_vec()))
    }

    /// Returns serialized system transaction payload by hash.
    /// C++ mapping: `DbStorage::getSystemTransaction(const trx_hash_t&) const`.
    pub fn system_rlp(&self, trx_hash: H256) -> Result<Option<Vec<u8>>> {
        Ok(self
            .db
            .get(Column::SystemTransaction, trx_hash.as_bytes())?
            .map(|value| value.as_ref().to_vec()))
    }

    /// Extracts one transaction payload from period data by transaction position.
    /// C++ mapping: `DbStorage::getTransaction(PbftPeriod, uint32_t) const`.
    pub fn by_period_position_rlp(&self, period: u64, position: u32) -> Result<Option<Vec<u8>>> {
        let Some(period_data) = self.db.get(Column::PeriodData, &period.to_le_bytes())? else {
            return Ok(None);
        };

        let period_data_rlp = rlp::Rlp::new(period_data.as_ref());
        let transactions = period_data_rlp.at(TRANSACTIONS_POS_IN_PERIOD_DATA)?;
        let trx = transactions.at(position as usize)?;
        Ok(Some(trx.as_raw().to_vec()))
    }

    /// Projects each regular transaction in stored order from one pinned period row.
    /// A missing period has no regular transactions. The projection borrows canonical RLP.
    pub fn map_period_transactions<T>(
        &self,
        period: u64,
        mut project: impl FnMut(&[u8]) -> Result<T>,
    ) -> Result<Vec<T>> {
        let Some(row) = self.db.get(Column::PeriodData, &period.to_le_bytes())? else {
            return Ok(Vec::new());
        };
        let transactions = rlp::Rlp::new(row.as_ref()).at(TRANSACTIONS_POS_IN_PERIOD_DATA)?;
        let count = transactions.item_count()?;
        (0..count)
            .map(|index| project(transactions.at(index)?.as_raw()))
            .collect()
    }

    /// Counts transactions embedded in period data for a finalized period.
    /// C++ mapping: `DbStorage::getTransactionCount(PbftPeriod) const`.
    pub fn count(&self, period: u64) -> Result<u64> {
        let Some(period_data) = self.db.get(Column::PeriodData, &period.to_le_bytes())? else {
            return Ok(0);
        };

        let period_data_rlp = rlp::Rlp::new(period_data.as_ref());
        let transactions = period_data_rlp.at(TRANSACTIONS_POS_IN_PERIOD_DATA)?;
        Ok(transactions.item_count()? as u64)
    }

    /// Returns all pending transaction payloads currently stored as non-finalized.
    /// C++ mapping: `DbStorage::getAllNonfinalizedTransactions()`.
    pub fn all_nonfinalized_rlp(&self) -> Result<Vec<Vec<u8>>> {
        let mut result = Vec::new();
        for entry in self.db.iter(Column::Transactions) {
            let (_, value) = entry?;
            result.push(value.into_vec());
        }
        Ok(result)
    }

    /// Returns all non-finalized transactions as persisted hash/RLP pairs.
    ///
    /// The hash is the exact `transactions` column key and the payload is the
    /// canonical RLP value stored under it. Invalid key lengths are reported as
    /// read errors because C++ recovery validates the key against the decoded
    /// transaction before rebuilding live sidecars.
    pub fn all_nonfinalized_with_hash(&self) -> Result<Vec<(H256, Vec<u8>)>> {
        let mut result = Vec::new();
        for entry in self.db.iter(Column::Transactions) {
            let (key, value) = entry?;
            if key.len() != 32 {
                return Err(StorageError::Read(format!(
                    "Invalid transaction hash size in non-finalized cache column: {}",
                    key.len()
                ))
                .into());
            }

            result.push((H256::from_slice(key.as_ref()), value.into_vec()));
        }
        Ok(result)
    }

    /// Returns every finalized transaction hash together with its finalized period.
    /// C++ mapping: `DbStorage::getAllTransactionPeriod()`.
    pub fn all_with_period(&self) -> Result<Vec<(H256, u64)>> {
        let mut result = Vec::new();
        for entry in self.db.iter(Column::TrxPeriod) {
            let (key, value) = entry?;
            if key.len() != 32 {
                return Err(StorageError::Read(format!(
                    "Invalid transaction hash size in trx_period: {}",
                    key.len()
                ))
                .into());
            }

            let period = rlp::Rlp::new(value.as_ref()).val_at(0)?;
            result.push((H256::from_slice(key.as_ref()), period));
        }
        Ok(result)
    }

    /// Returns serialized list of system transaction hashes for a period.
    /// C++ mapping: `DbStorage::getPeriodSystemTransactionsHashes(PbftPeriod) const`.
    pub fn period_system_hashes_rlp(&self, period: u64) -> Result<Vec<u8>> {
        Ok(self
            .db
            .get(Column::PeriodSystemTransactions, &period.to_le_bytes())?
            .map(|value| value.as_ref().to_vec())
            .unwrap_or_default())
    }
}

impl<D: DbReader + DbWriter> TransactionRepository<D> {
    /// Stores a pending transaction payload by hash.
    /// C++ mapping: `DbStorage::addTransactionToBatch(Transaction const&, Batch&)`.
    pub fn write(&self, trx_hash: H256, trx_rlp: &[u8]) -> Result<()> {
        self.db
            .put(Column::Transactions, trx_hash.as_bytes(), trx_rlp)
    }

    /// Appends a pending transaction payload write to a caller-owned storage batch.
    ///
    /// Inputs:
    /// - `batch`: Rust storage write batch that owns the eventual atomic commit.
    /// - `trx_hash`: canonical transaction hash used as the pending transaction key.
    /// - `trx_rlp`: canonical transaction RLP payload stored without decoding.
    ///
    /// Outputs:
    /// - Appends a put in `transactions`.
    ///
    /// Invariants and edge behavior:
    /// - Existing pending payloads for the same hash are overwritten, matching
    ///   legacy RocksDB put semantics.
    pub fn write_in_batch(
        &self,
        batch: &mut D::Batch,
        trx_hash: H256,
        trx_rlp: &[u8],
    ) -> Result<()> {
        self.db
            .batch_put(batch, Column::Transactions, trx_hash.as_bytes(), trx_rlp)
    }

    /// Removes a pending transaction payload by hash.
    /// C++ mapping: `DbStorage::removeTransactionToBatch(trx_hash_t const&, Batch&)`.
    pub fn remove(&self, trx_hash: H256) -> Result<()> {
        self.db.delete(Column::Transactions, trx_hash.as_bytes())
    }

    /// Appends pending transaction payload removal to a caller-owned storage batch.
    ///
    /// Inputs:
    /// - `batch`: Rust storage write batch that owns the eventual atomic commit.
    /// - `trx_hash`: canonical transaction hash used as the pending transaction key.
    ///
    /// Outputs:
    /// - Appends a delete in `transactions`.
    ///
    /// Invariants and edge behavior:
    /// - Missing keys are RocksDB delete no-ops, matching legacy storage
    ///   behavior.
    pub fn remove_in_batch(&self, batch: &mut D::Batch, trx_hash: H256) -> Result<()> {
        self.db
            .batch_delete(batch, Column::Transactions, trx_hash.as_bytes())
    }

    /// Stores finalized transaction location metadata (period, position, optional
    /// system marker) for a transaction hash.
    /// C++ mapping: `DbStorage::addTransactionLocationToBatch(Batch&, trx_hash_t const&, PbftPeriod, uint32_t, bool)`.
    pub fn write_location(
        &self,
        trx_hash: H256,
        period: u64,
        position: u32,
        is_system: bool,
    ) -> Result<()> {
        let location = StoredTransactionLocation {
            period,
            position,
            is_system,
        };

        self.db.put(
            Column::TrxPeriod,
            trx_hash.as_bytes(),
            &rlp::encode(&location),
        )
    }

    /// Appends finalized transaction location metadata to a caller-owned batch.
    ///
    /// Inputs:
    /// - `batch`: Rust storage write batch that owns the eventual atomic commit.
    /// - `trx_hash`: canonical transaction hash used as the location key.
    /// - `period`: finalized PBFT period containing the transaction.
    /// - `position`: transaction position inside the finalized period payload.
    /// - `is_system`: when true, appends the legacy third RLP item that marks a
    ///   system transaction.
    ///
    /// Outputs:
    /// - Appends a put in `trx_period`.
    ///
    /// Invariants and edge behavior:
    /// - The value is encoded as legacy RLP `[period, position]` or
    ///   `[period, position, true]`, matching C++ `TransactionLocation`.
    pub fn write_location_in_batch(
        &self,
        batch: &mut D::Batch,
        trx_hash: H256,
        period: u64,
        position: u32,
        is_system: bool,
    ) -> Result<()> {
        let location = StoredTransactionLocation {
            period,
            position,
            is_system,
        };

        self.db.batch_put(
            batch,
            Column::TrxPeriod,
            trx_hash.as_bytes(),
            &rlp::encode(&location),
        )
    }

    /// Stores a system transaction payload by hash.
    /// C++ mapping: `DbStorage::addSystemTransactionToBatch(Batch&, SharedTransaction)`.
    pub fn write_system(&self, trx_hash: H256, trx_rlp: &[u8]) -> Result<()> {
        self.db
            .put(Column::SystemTransaction, trx_hash.as_bytes(), trx_rlp)
    }

    /// Appends a system transaction payload write to a caller-owned storage batch.
    ///
    /// Inputs:
    /// - `batch`: Rust storage write batch that owns the eventual atomic commit.
    /// - `trx_hash`: canonical system transaction hash.
    /// - `trx_rlp`: canonical system transaction RLP payload stored without decoding.
    ///
    /// Outputs:
    /// - Appends a put in `system_transaction`.
    pub fn write_system_in_batch(
        &self,
        batch: &mut D::Batch,
        trx_hash: H256,
        trx_rlp: &[u8],
    ) -> Result<()> {
        self.db.batch_put(
            batch,
            Column::SystemTransaction,
            trx_hash.as_bytes(),
            trx_rlp,
        )
    }

    /// Stores serialized system transaction hash list for a finalized period.
    /// C++ mapping: `DbStorage::addPeriodSystemTransactions(Batch&, SharedTransactions, PbftPeriod)`.
    pub fn write_period_system_hashes(&self, period: u64, hashes_rlp: &[u8]) -> Result<()> {
        self.db.put(
            Column::PeriodSystemTransactions,
            &period.to_le_bytes(),
            hashes_rlp,
        )
    }

    /// Appends serialized system transaction hash list to a caller-owned batch.
    ///
    /// Inputs:
    /// - `batch`: Rust storage write batch that owns the eventual atomic commit.
    /// - `period`: finalized PBFT period used as the hash-list key.
    /// - `hashes_rlp`: legacy RLP list of system transaction hashes.
    ///
    /// Outputs:
    /// - Appends a put in `period_system_transactions`.
    ///
    /// Invariants and edge behavior:
    /// - The hash list remains opaque bytes at this boundary because C++ still
    ///   materializes the system transaction objects.
    pub fn write_period_system_hashes_in_batch(
        &self,
        batch: &mut D::Batch,
        period: u64,
        hashes_rlp: &[u8],
    ) -> Result<()> {
        self.db.batch_put(
            batch,
            Column::PeriodSystemTransactions,
            &period.to_le_bytes(),
            hashes_rlp,
        )
    }
}

#[cfg(test)]
mod tests;
