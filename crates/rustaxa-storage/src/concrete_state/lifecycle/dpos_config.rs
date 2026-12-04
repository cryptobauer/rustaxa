use super::*;

impl ConcreteStateLifecycle {
    /// Initializes an empty history the same way Taraxa's StateAPI does on startup.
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
