//! Raw RocksDB and coordinated database implementations of the storage ports.

use super::*;

impl DbReader for DBWithThreadMode<MultiThreaded> {
    type Slice<'a> = DBPinnableSlice<'a>;

    fn exist(&self, col: Column, key: &[u8]) -> Result<bool> {
        col.validate_key(key)?;
        let handle = self.cf_handle(col.name()).ok_or_else(|| {
            StorageError::Config(format!("Missing column family: {}", col.name()))
        })?;

        if !self.key_may_exist_cf(&handle, key) {
            return Ok(false);
        }

        self.get_pinned_cf(&handle, key)
            .map(|value| value.is_some())
            .map_err(|e| StorageError::Database(e).into())
    }

    fn get<'a>(&'a self, col: Column, key: &[u8]) -> Result<Option<Self::Slice<'a>>> {
        col.validate_key(key)?;
        let handle = self.cf_handle(col.name()).ok_or_else(|| {
            StorageError::Config(format!("Missing column family: {}", col.name()))
        })?;
        self.get_pinned_cf(&handle, key)
            .map_err(|e| StorageError::Database(e).into())
    }

    fn get_at_or_before(&self, col: Column, key: &[u8]) -> Result<Option<KeyValueEntry>> {
        col.validate_key(key)?;
        let handle = self.cf_handle(col.name()).ok_or_else(|| {
            StorageError::Config(format!("Missing column family: {}", col.name()))
        })?;
        let mut iter = self.iterator_cf(
            &handle,
            rocksdb::IteratorMode::From(key, rocksdb::Direction::Reverse),
        );
        match iter.next() {
            Some(res) => res
                .map(|(k, v)| Some((k, v)))
                .map_err(|e| StorageError::Database(e).into()),
            None => Ok(None),
        }
    }

    fn get_at_or_after(&self, col: Column, key: &[u8]) -> Result<Option<KeyValueEntry>> {
        col.validate_key(key)?;
        let handle = self.cf_handle(col.name()).ok_or_else(|| {
            StorageError::Config(format!("Missing column family: {}", col.name()))
        })?;
        let mut iter = self.iterator_cf(
            &handle,
            rocksdb::IteratorMode::From(key, rocksdb::Direction::Forward),
        );
        match iter.next() {
            Some(res) => res
                .map(|(k, v)| Some((k, v)))
                .map_err(|e| StorageError::Database(e).into()),
            None => Ok(None),
        }
    }

    fn iter<'a>(&'a self, col: Column) -> DbIterator<'a> {
        match self.cf_handle(col.name()) {
            Some(handle) => {
                let iter = self
                    .iterator_cf(&handle, rocksdb::IteratorMode::Start)
                    .map(|res| res.map_err(|e| StorageError::Database(e).into()));
                Box::new(iter)
            }
            None => Box::new(std::iter::once(Err(StorageError::Config(format!(
                "Missing column family: {}",
                col.name()
            ))
            .into()))),
        }
    }

    fn iter_rev<'a>(&'a self, col: Column) -> DbIterator<'a> {
        match self.cf_handle(col.name()) {
            Some(handle) => {
                let iter = self
                    .iterator_cf(&handle, rocksdb::IteratorMode::End)
                    .map(|res| res.map_err(|e| StorageError::Database(e).into()));
                Box::new(iter)
            }
            None => Box::new(std::iter::once(Err(StorageError::Config(format!(
                "Missing column family: {}",
                col.name()
            ))
            .into()))),
        }
    }
}

impl DbWriter for DBWithThreadMode<MultiThreaded> {
    type Batch = WriteBatch;

    fn create_batch(&self) -> Self::Batch {
        WriteBatch::default()
    }

    fn batch_put(
        &self,
        batch: &mut Self::Batch,
        col: Column,
        key: &[u8],
        value: &[u8],
    ) -> Result<()> {
        col.validate_key(key)?;
        let handle = self.cf_handle(col.name()).ok_or_else(|| {
            StorageError::Config(format!("Missing column family: {}", col.name()))
        })?;
        batch.put_cf(&handle, key, value);
        Ok(())
    }

    fn batch_delete(&self, batch: &mut Self::Batch, col: Column, key: &[u8]) -> Result<()> {
        col.validate_key(key)?;
        let handle = self.cf_handle(col.name()).ok_or_else(|| {
            StorageError::Config(format!("Missing column family: {}", col.name()))
        })?;
        batch.delete_cf(&handle, key);
        Ok(())
    }

    fn commit_batch(&self, batch: Self::Batch) -> Result<()> {
        self.write_opt(batch, &WriteOptions::default())
            .map_err(|e| StorageError::Database(e).into())
    }

    fn commit_batch_with_sync(&self, batch: Self::Batch, sync: bool) -> Result<()> {
        let mut options = WriteOptions::default();
        options.set_sync(sync);
        self.write_opt(batch, &options)
            .map_err(|e| StorageError::Database(e).into())
    }

    fn put(&self, col: Column, key: &[u8], value: &[u8]) -> Result<()> {
        col.validate_key(key)?;
        let handle = self.cf_handle(col.name()).ok_or_else(|| {
            StorageError::Config(format!("Missing column family: {}", col.name()))
        })?;
        self.put_cf(&handle, key, value)
            .map_err(|e| StorageError::Database(e).into())
    }

    fn delete(&self, col: Column, key: &[u8]) -> Result<()> {
        col.validate_key(key)?;
        let handle = self.cf_handle(col.name()).ok_or_else(|| {
            StorageError::Config(format!("Missing column family: {}", col.name()))
        })?;
        self.delete_cf(&handle, key)
            .map_err(|e| StorageError::Database(e).into())
    }
}

impl DbReader for CoordinatedDatabase {
    type Slice<'a> = DBPinnableSlice<'a>;

    fn exist(&self, col: Column, key: &[u8]) -> Result<bool> {
        DbReader::exist(&self.raw, col, key)
    }

    fn get<'a>(&'a self, col: Column, key: &[u8]) -> Result<Option<Self::Slice<'a>>> {
        DbReader::get(&self.raw, col, key)
    }

    fn get_at_or_before(&self, col: Column, key: &[u8]) -> Result<Option<KeyValueEntry>> {
        DbReader::get_at_or_before(&self.raw, col, key)
    }

    fn get_at_or_after(&self, col: Column, key: &[u8]) -> Result<Option<KeyValueEntry>> {
        DbReader::get_at_or_after(&self.raw, col, key)
    }

    fn iter<'a>(&'a self, col: Column) -> DbIterator<'a> {
        DbReader::iter(&self.raw, col)
    }

    fn iter_rev<'a>(&'a self, col: Column) -> DbIterator<'a> {
        DbReader::iter_rev(&self.raw, col)
    }
}

impl DbWriter for CoordinatedDatabase {
    type Batch = WriteBatch;

    fn create_batch(&self) -> Self::Batch {
        DbWriter::create_batch(&self.raw)
    }

    fn batch_put(
        &self,
        batch: &mut Self::Batch,
        col: Column,
        key: &[u8],
        value: &[u8],
    ) -> Result<()> {
        DbWriter::batch_put(&self.raw, batch, col, key, value)
    }

    fn batch_delete(&self, batch: &mut Self::Batch, col: Column, key: &[u8]) -> Result<()> {
        DbWriter::batch_delete(&self.raw, batch, col, key)
    }

    fn commit_batch(&self, batch: Self::Batch) -> Result<()> {
        let _mutation = self.coordinator.begin_mutation()?;
        DbWriter::commit_batch(&self.raw, batch)
    }

    fn commit_batch_with_sync(&self, batch: Self::Batch, sync: bool) -> Result<()> {
        let _mutation = self.coordinator.begin_mutation()?;
        DbWriter::commit_batch_with_sync(&self.raw, batch, sync)
    }

    fn put(&self, col: Column, key: &[u8], value: &[u8]) -> Result<()> {
        let _mutation = self.coordinator.begin_mutation()?;
        DbWriter::put(&self.raw, col, key, value)
    }

    fn delete(&self, col: Column, key: &[u8]) -> Result<()> {
        let _mutation = self.coordinator.begin_mutation()?;
        DbWriter::delete(&self.raw, col, key)
    }
}
