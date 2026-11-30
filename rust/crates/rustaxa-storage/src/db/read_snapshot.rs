//! Reads of metadata pinned to a single RocksDB sequence.

use super::*;

impl StorageReadSnapshot<'_> {
    /// Returns the owned value at this snapshot's sequence, or a read error.
    pub fn get(&self, column: Column, key: &[u8]) -> Result<Option<Vec<u8>>> {
        column.validate_key(key)?;
        let handle = self.db.cf_handle(column.name()).ok_or_else(|| {
            StorageError::Config(format!("Missing column family: {}", column.name()))
        })?;
        self.snapshot
            .get_cf(&handle, key)
            .map_err(|error| StorageError::Database(error).into())
    }

    /// Reads the exact rule schedule at this sequence without enrollment.
    /// Missing and empty values stay distinct. Read errors propagate.
    pub fn pbft_execution_schedule_raw(&self) -> Result<Option<Vec<u8>>> {
        self.get(Column::Status, crate::metadata::PBFT_EXECUTION_SCHEDULE_KEY)
    }

    /// Reads the opaque pending-publication marker at this snapshot's sequence.
    /// Missing and empty values remain distinct. Read errors propagate.
    pub fn external_evm_pending_publication_raw(&self) -> Result<Option<Vec<u8>>> {
        self.get(
            Column::FinalChainMeta,
            crate::final_chain::EXTERNAL_EVM_PENDING_PUBLICATION_KEY,
        )
    }

    /// Reads the exact native snapshot at this sequence. Missing and empty
    /// values remain distinct, and backend errors propagate.
    pub fn dpos_snapshot_raw(&self, number: u64) -> Result<Option<Vec<u8>>> {
        self.get(
            Column::FinalChainMeta,
            &FinalChainRepository::<DBWithThreadMode<MultiThreaded>>::dpos_snapshot_key(number),
        )
    }

    /// Reads the recorded application pairing at this sequence without
    /// initializing it. Missing and empty values remain distinct.
    pub fn concrete_state_pairing_raw(&self) -> Result<Option<Vec<u8>>> {
        self.get(
            Column::FinalChainMeta,
            FinalChainRepository::<DBWithThreadMode<MultiThreaded>>::CONCRETE_STATE_PAIRING_KEY,
        )
    }
}
