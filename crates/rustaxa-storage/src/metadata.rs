use anyhow::Result;
use std::sync::Arc;

use crate::Column;
use crate::SINGLE_VALUE_KEY;
use crate::StorageError;
use crate::db::{DbReader, DbWriter};

pub(crate) const PBFT_EXECUTION_SCHEDULE_KEY: &[u8] = b"rustaxa/pbft-execution-schedule/v1";

pub struct MetadataRepository<D: DbReader> {
    db: Arc<D>,
}

impl<D: DbReader> MetadataRepository<D> {
    /// Creates a metadata repository over the shared database handle.
    pub fn new(db: Arc<D>) -> Self {
        MetadataRepository { db }
    }

    /// Returns the configured genesis hash when present and non-empty.
    /// C++ mapping: `DbStorage::getGenesisHash()`.
    pub fn genesis_hash(&self) -> Result<Option<Vec<u8>>> {
        Ok(self
            .db
            .get(Column::Genesis, &SINGLE_VALUE_KEY)?
            .map(|value| value.as_ref().to_vec())
            .filter(|value| !value.is_empty()))
    }

    /// Reads the exact rule schedule record. Missing and empty records stay distinct.
    /// This read does not approve a schedule or select execution rules.
    pub fn pbft_execution_schedule_raw(&self) -> Result<Option<Vec<u8>>> {
        Ok(self
            .db
            .get(Column::Status, PBFT_EXECUTION_SCHEDULE_KEY)?
            .map(|value| value.as_ref().to_vec()))
    }

    /// Returns up to `count` latest sortition parameter changes in chronological order.
    /// C++ mapping: `DbStorage::getLastSortitionParams(size_t)`.
    ///
    /// The returned list is ordered oldest to newest, matching the C++ storage API.
    /// We iterate the column in reverse so we can stop after collecting the latest
    /// `count` entries, then reverse the collected slice to restore the expected
    /// chronological order.
    pub fn last_sortition_params_changes_rlp(&self, count: usize) -> Result<Vec<Vec<u8>>> {
        let mut changes = Vec::new();
        for item in self.db.iter_rev(Column::SortitionParamsChange) {
            if changes.len() >= count {
                break;
            }
            let (_, value) = item?;
            changes.push(value.into_vec());
        }

        changes.reverse();
        Ok(changes)
    }

    /// Returns the latest sortition parameter change at-or-before a target period.
    /// C++ mapping: `DbStorage::getParamsChangeForPeriod(PbftPeriod)`.
    pub fn params_change_for_period_rlp(&self, period: u64) -> Result<Option<Vec<u8>>> {
        let Some((_, value)) = self
            .db
            .get_at_or_before(Column::SortitionParamsChange, &period.to_le_bytes())?
        else {
            return Ok(None);
        };

        Ok(Some(value.into_vec()))
    }

    /// Loads a status counter value, defaulting to zero when the key is absent.
    /// C++ mapping: `DbStorage::getStatusField(StatusDbField const&)`.
    pub fn status_field(&self, field: u8) -> Result<u64> {
        Ok(self.status_field_optional(field)?.unwrap_or(0))
    }

    /// Reads a status value and preserves the distinction between absence and zero.
    pub fn status_field_optional(&self, field: u8) -> Result<Option<u64>> {
        self.db
            .get(Column::Status, &[field])?
            .map(|value| Self::decode_u64_value(value.as_ref(), Column::Status))
            .transpose()
    }

    /// Returns the lambda value for a period, optionally falling back to the
    /// nearest prior persisted value.
    /// C++ mapping: `DbStorage::getPeriodLambda(PbftPeriod, bool)`.
    pub fn period_lambda(&self, period: u64, find_closest: bool) -> Result<Option<u32>> {
        if find_closest {
            let Some((_, value)) = self
                .db
                .get_at_or_before(Column::PeriodLambda, &period.to_le_bytes())?
            else {
                return Ok(None);
            };
            return Self::decode_u32_value(value.as_ref(), Column::PeriodLambda).map(Some);
        }

        let Some(value) = self.db.get(Column::PeriodLambda, &period.to_le_bytes())? else {
            return Ok(None);
        };

        Self::decode_u32_value(value.as_ref(), Column::PeriodLambda).map(Some)
    }

    /// Returns the current rounds-count threshold used for dynamic lambda tuning.
    /// C++ mapping: `DbStorage::getRoundsCountDynamicLambda()`.
    pub fn rounds_count_dynamic_lambda(&self) -> Result<u32> {
        let Some(value) = self
            .db
            .get(Column::RoundsCountDynamicLambda, &SINGLE_VALUE_KEY)?
        else {
            return Ok(0);
        };

        Self::decode_u32_value(value.as_ref(), Column::RoundsCountDynamicLambda)
    }

    /// Returns all persisted block reward stats keyed by period.
    /// C++ mapping: `DbStorage::getBlocksRewardsStats() const`.
    pub fn block_rewards_stats_rlp(&self) -> Result<Vec<(u64, Vec<u8>)>> {
        let mut stats = Vec::new();
        for item in self.db.iter(Column::BlockRewardsStats) {
            let (key, value) = item?;
            let period = Self::decode_u64_key(&key, Column::BlockRewardsStats)?;
            stats.push((period, value.into_vec()));
        }

        Ok(stats)
    }

    fn decode_u64_key(bytes: &[u8], column: Column) -> Result<u64> {
        if bytes.len() != std::mem::size_of::<u64>() {
            return Err(StorageError::Read(format!(
                "Invalid key size in {}: expected {}, got {}",
                column.name(),
                std::mem::size_of::<u64>(),
                bytes.len()
            ))
            .into());
        }

        let mut arr = [0u8; 8];
        arr.copy_from_slice(bytes);
        Ok(u64::from_le_bytes(arr))
    }

    fn decode_u64_value(bytes: &[u8], column: Column) -> Result<u64> {
        if bytes.len() != std::mem::size_of::<u64>() {
            return Err(StorageError::Read(format!(
                "Invalid value size in {}: expected {}, got {}",
                column.name(),
                std::mem::size_of::<u64>(),
                bytes.len()
            ))
            .into());
        }

        let mut arr = [0u8; 8];
        arr.copy_from_slice(bytes);
        Ok(u64::from_le_bytes(arr))
    }

    fn decode_u32_value(bytes: &[u8], column: Column) -> Result<u32> {
        if bytes.len() != std::mem::size_of::<u32>() {
            return Err(StorageError::Read(format!(
                "Invalid value size in {}: expected {}, got {}",
                column.name(),
                std::mem::size_of::<u32>(),
                bytes.len()
            ))
            .into());
        }

        let mut arr = [0u8; 4];
        arr.copy_from_slice(bytes);
        Ok(u32::from_le_bytes(arr))
    }
}

impl<D: DbReader + DbWriter> MetadataRepository<D> {
    /// Writes genesis hash only when it has not been initialized yet.
    /// C++ mapping: `DbStorage::setGenesisHash(const h256&)` (write-once behavior).
    pub fn set_genesis_hash_if_empty(&self, genesis_hash: &[u8]) -> Result<()> {
        if !self.db.exist(Column::Genesis, &SINGLE_VALUE_KEY)? {
            self.db
                .put(Column::Genesis, &SINGLE_VALUE_KEY, genesis_hash)?;
        }
        Ok(())
    }

    /// Persists a status counter value.
    /// C++ mapping: `DbStorage::saveStatusField(StatusDbField const&, uint64_t)`.
    pub fn write_status_field(&self, field: u8, value: u64) -> Result<()> {
        self.db.put(Column::Status, &[field], &value.to_le_bytes())
    }

    /// Appends a status counter write to an existing native storage batch.
    ///
    /// Inputs are the C++-compatible status-field discriminant and value.
    /// Output is only mutation of the supplied batch; callers own commit/drop
    /// ordering. This is the typed Rust replacement for storage-shim raw
    /// `status` column appends.
    pub fn write_status_field_in_batch(
        &self,
        batch: &mut D::Batch,
        field: u8,
        value: u64,
    ) -> Result<()> {
        self.db
            .batch_put(batch, Column::Status, &[field], &value.to_le_bytes())
    }

    /// Appends a rule schedule record to the caller's batch.
    /// The caller must validate canonical bytes and approval before commit.
    /// This method does not enroll or approve a schedule.
    pub fn write_pbft_execution_schedule_in_batch(
        &self,
        batch: &mut D::Batch,
        canonical_record: &[u8],
    ) -> Result<()> {
        self.db.batch_put(
            batch,
            Column::Status,
            PBFT_EXECUTION_SCHEDULE_KEY,
            canonical_record,
        )
    }

    /// Stores sortition parameter change payload for a period.
    /// C++ mapping: `DbStorage::saveSortitionParamsChange(PbftPeriod, const SortitionParamsChange&, Batch&)`.
    pub fn write_sortition_params_change(&self, period: u64, params_rlp: &[u8]) -> Result<()> {
        self.db.put(
            Column::SortitionParamsChange,
            &period.to_le_bytes(),
            params_rlp,
        )
    }

    /// Appends a sortition-parameter change payload to an existing native batch.
    ///
    /// Inputs are the legacy period key and already-encoded params RLP. The
    /// method chooses the compatibility column and key encoding so C++ shims no
    /// longer materialize this raw storage row.
    pub fn write_sortition_params_change_in_batch(
        &self,
        batch: &mut D::Batch,
        period: u64,
        params_rlp: &[u8],
    ) -> Result<()> {
        self.db.batch_put(
            batch,
            Column::SortitionParamsChange,
            &period.to_le_bytes(),
            params_rlp,
        )
    }

    /// Persists the dynamic lambda used for a specific period.
    /// C++ mapping: `DbStorage::savePeriodLambda(PbftPeriod, uint32_t, Batch&)`.
    pub fn write_period_lambda(&self, period: u64, period_lambda: u32) -> Result<()> {
        self.db.put(
            Column::PeriodLambda,
            &period.to_le_bytes(),
            &period_lambda.to_le_bytes(),
        )
    }

    /// Appends a dynamic-lambda write to an existing native storage batch.
    ///
    /// Inputs are the period and lambda value. The method preserves legacy
    /// little-endian key/value encoding while keeping the column choice in
    /// `rustaxa-storage`.
    pub fn write_period_lambda_in_batch(
        &self,
        batch: &mut D::Batch,
        period: u64,
        period_lambda: u32,
    ) -> Result<()> {
        self.db.batch_put(
            batch,
            Column::PeriodLambda,
            &period.to_le_bytes(),
            &period_lambda.to_le_bytes(),
        )
    }

    /// Persists the rounds-count parameter that controls dynamic lambda updates.
    /// C++ mapping: `DbStorage::saveRoundsCountDynamicLambda(uint32_t, Batch&)`.
    pub fn write_rounds_count_dynamic_lambda(&self, rounds_count: u32) -> Result<()> {
        self.db.put(
            Column::RoundsCountDynamicLambda,
            &SINGLE_VALUE_KEY,
            &rounds_count.to_le_bytes(),
        )
    }

    /// Appends a rounds-count dynamic-lambda write to an existing native batch.
    ///
    /// The key is the single-value metadata key used by the legacy schema.
    /// Callers own commit/drop ordering through the supplied batch.
    pub fn write_rounds_count_dynamic_lambda_in_batch(
        &self,
        batch: &mut D::Batch,
        rounds_count: u32,
    ) -> Result<()> {
        self.db.batch_put(
            batch,
            Column::RoundsCountDynamicLambda,
            &SINGLE_VALUE_KEY,
            &rounds_count.to_le_bytes(),
        )
    }

    /// Persists serialized block reward statistics for a period.
    /// C++ mapping: `DbStorage::saveBlockRewardsStats(uint64_t, const rewards::BlockStats&, Batch&)`.
    pub fn write_block_rewards_stats(&self, period: u64, stats_rlp: &[u8]) -> Result<()> {
        self.db
            .put(Column::BlockRewardsStats, &period.to_le_bytes(), stats_rlp)
    }

    /// Appends serialized block reward statistics to an existing native batch.
    ///
    /// Inputs are the target period and legacy-compatible encoded stats RLP.
    /// Output is only mutation of the caller-owned batch.
    pub fn write_block_rewards_stats_in_batch(
        &self,
        batch: &mut D::Batch,
        period: u64,
        stats_rlp: &[u8],
    ) -> Result<()> {
        self.db.batch_put(
            batch,
            Column::BlockRewardsStats,
            &period.to_le_bytes(),
            stats_rlp,
        )
    }

    /// Removes every stored block reward stats entry.
    pub fn clear_block_rewards_stats(&self) -> Result<()> {
        let mut batch = self.db.create_batch();
        for item in self.db.iter(Column::BlockRewardsStats) {
            let (key, _) = item?;
            self.db
                .batch_delete(&mut batch, Column::BlockRewardsStats, &key)?;
        }
        self.db.commit_batch(batch)
    }
}

#[cfg(test)]
mod tests;
