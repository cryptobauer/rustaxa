//! Collect the last operation per key and capture its durable predecessor.
use super::*;
use rocksdb::WriteBatchIteratorCf;
use std::collections::{BTreeMap, HashMap};

type PendingRows = BTreeMap<(&'static str, Vec<u8>), (Column, Option<Vec<u8>>)>;

struct Collect {
    names: HashMap<u32, Column>,
    rows: PendingRows,
    count: usize,
    bytes: usize,
    failed: bool,
}
impl Collect {
    fn put(&mut self, id: u32, key: &[u8], value: Option<&[u8]>) {
        self.count = self.count.saturating_add(1);
        self.bytes = self
            .bytes
            .saturating_add(key.len())
            .saturating_add(value.map_or(0, <[u8]>::len));
        let Some(column) = self.names.get(&id).copied() else {
            self.failed = true;
            return;
        };
        if self.failed
            || self.count > MAX_ROWS
            || self.bytes > MAX_BYTES
            || (column == Column::Status && key == PBFT_CERTIFIED_INTENT_KEY)
        {
            self.failed = true;
            return;
        }
        self.rows.insert(
            (column.name(), key.to_vec()),
            (column, value.map(Vec::from)),
        );
    }
}
impl WriteBatchIteratorCf for Collect {
    fn put_cf(&mut self, id: u32, key: &[u8], value: &[u8]) {
        self.put(id, key, Some(value));
    }
    fn delete_cf(&mut self, id: u32, key: &[u8]) {
        self.put(id, key, None);
    }
    fn merge_cf(&mut self, _: u32, _: &[u8], _: &[u8]) {
        self.failed = true;
    }
}

impl Storage {
    /// Captures last-write semantics and exact initial values without a write.
    pub fn prepare_certified_primary(
        &self,
        batch: &StorageWriteBatch,
    ) -> Result<CertifiedPrimaryPlan> {
        ensure!(
            batch.len() <= MAX_ROWS && batch.data().len() <= MAX_BYTES,
            "CERTIFIED_PRIMARY_BATCH_LIMIT"
        );
        let mut collector = Collect {
            names: HashMap::new(),
            rows: BTreeMap::new(),
            count: 0,
            bytes: 0,
            failed: false,
        };
        struct Id(Option<u32>);
        impl WriteBatchIteratorCf for Id {
            fn put_cf(&mut self, id: u32, _: &[u8], _: &[u8]) {
                self.0 = Some(id);
            }
            fn delete_cf(&mut self, _: u32, _: &[u8]) {}
            fn merge_cf(&mut self, _: u32, _: &[u8], _: &[u8]) {}
        }
        let cursor_column = self.pbft().cursor_row().0;
        let legacy = (cursor_column == Column::FinalizedRewardVoteCursor).then_some(cursor_column);
        for column in Column::all().iter().copied().chain(legacy) {
            let mut probe = self.create_write_batch();
            self.batch_put_raw(&mut probe, column, &[0; 8], b"")?;
            let mut id = Id(None);
            probe.iterate_cf(&mut id);
            ensure!(
                collector
                    .names
                    .insert(
                        id.0.ok_or_else(|| anyhow::anyhow!("CERTIFIED_PRIMARY_CF_ID"))?,
                        column
                    )
                    .is_none(),
                "CERTIFIED_PRIMARY_DUPLICATE_CF"
            );
        }
        batch.iterate_cf(&mut collector);
        // Range deletions and unsupported records do not have iterator callbacks.
        ensure!(
            !collector.failed && collector.count == batch.len(),
            "CERTIFIED_PRIMARY_UNSUPPORTED_OPERATION"
        );
        let mut payload = 0_usize;
        let mut rows = Vec::new();
        for ((name, key), (column, next)) in collector.rows {
            let prior = crate::db::DbReader::get(self, column, &key)?;
            // Charge both nested option lists before retaining the pinned predecessor.
            let row_size = encoded_row_size(
                name,
                &key,
                prior.as_ref().map(|p| p.as_ref()),
                next.as_deref(),
            );
            payload = payload
                .checked_add(row_size)
                .ok_or_else(|| anyhow::anyhow!("CERTIFIED_PRIMARY_SIZE_OVERFLOW"))?;
            ensure!(
                list(payload) <= MAX_BYTES,
                "CERTIFIED_PRIMARY_PRIOR_VALUE_LIMIT"
            );
            rows.push(Row {
                prior: prior.map(|p| p.as_ref().to_vec()),
                column,
                key,
                next,
            });
        }
        let plan = CertifiedPrimaryPlan {
            rows,
            reward_reset: None,
        };
        ensure!(
            plan.encode().len() <= MAX_BYTES,
            "CERTIFIED_PRIMARY_ENCODED_LIMIT"
        );
        Ok(plan)
    }
}
