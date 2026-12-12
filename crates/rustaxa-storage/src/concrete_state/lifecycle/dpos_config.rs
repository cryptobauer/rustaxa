//! Seeds the concrete DPoS configuration history only if it has no entries.

use super::*;

impl ConcreteStateLifecycle {
    /// Stores the supplied genesis bytes at the empty key in column 8.
    /// Existing history takes precedence even if the genesis entry is absent.
    pub fn initialize_dpos_config(&self, genesis: &[u8]) -> Result<(), ConcreteReadError> {
        let db = &self.writer.db;
        let cf = db
            .cf_handle("8")
            .ok_or_else(|| corrupt("missing DPoS configuration column"))?;
        if db
            .iterator_cf(&cf, rocksdb::IteratorMode::Start)
            .next()
            .transpose()
            .map_err(io)?
            .is_none()
        {
            let mut batch = WriteBatch::default();
            batch.put_cf(&cf, [], genesis);
            write_sync(db, batch)?;
        }
        Ok(())
    }
}
