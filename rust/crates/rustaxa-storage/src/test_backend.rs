//! In-memory database for repository tests. Each iterator captures one column
//! under the same lock that publishes all operations in a write batch.

use crate::Column;
use crate::db::{DbIterator, DbReader, DbWriter, KeyValueEntry};
use anyhow::Result;
use parking_lot::RwLock;
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Key {
    Bytes(Vec<u8>),
    Number(u64),
}

impl Key {
    fn new(col: Column, bytes: &[u8]) -> Result<Self> {
        col.validate_key(bytes)?;
        Ok(if col.uses_uint64_comparator() {
            Self::Number(u64::from_le_bytes(bytes.try_into()?))
        } else {
            Self::Bytes(bytes.to_vec())
        })
    }

    fn row(&self, value: &[u8]) -> KeyValueEntry {
        let key = match self {
            Self::Bytes(bytes) => bytes.clone().into_boxed_slice(),
            Self::Number(number) => Box::from(number.to_le_bytes()),
        };
        (key, Box::from(value))
    }
}

type Columns = HashMap<Column, BTreeMap<Key, Vec<u8>>>;

#[derive(Default)]
pub(crate) struct MemoryStore {
    columns: RwLock<Columns>,
    reject_direct_put: bool,
}

impl MemoryStore {
    pub(crate) fn rejecting_direct_put() -> Self {
        Self {
            reject_direct_put: true,
            ..Self::default()
        }
    }

    /// Install a fixture before the repository calls its writer.
    pub(crate) fn seed(&self, col: Column, key: &[u8], value: &[u8]) {
        let key = Key::new(col, key).expect("valid fixture key");
        self.columns
            .write()
            .entry(col)
            .or_default()
            .insert(key, value.to_vec());
    }

    fn rows(&self, col: Column) -> Vec<KeyValueEntry> {
        self.columns
            .read()
            .get(&col)
            .into_iter()
            .flatten()
            .map(|(k, v)| k.row(v))
            .collect()
    }
}

impl DbReader for MemoryStore {
    type Slice<'a> = Vec<u8>;

    fn get(&self, col: Column, key: &[u8]) -> Result<Option<Vec<u8>>> {
        let key = Key::new(col, key)?;
        Ok(self
            .columns
            .read()
            .get(&col)
            .and_then(|rows| rows.get(&key).cloned()))
    }

    fn exist(&self, col: Column, key: &[u8]) -> Result<bool> {
        Ok(self.get(col, key)?.is_some())
    }

    fn get_at_or_before(&self, col: Column, key: &[u8]) -> Result<Option<KeyValueEntry>> {
        let key = Key::new(col, key)?;
        Ok(self
            .columns
            .read()
            .get(&col)
            .and_then(|rows| rows.range(..=key).next_back())
            .map(|(k, v)| k.row(v)))
    }

    fn get_at_or_after(&self, col: Column, key: &[u8]) -> Result<Option<KeyValueEntry>> {
        let key = Key::new(col, key)?;
        Ok(self
            .columns
            .read()
            .get(&col)
            .and_then(|rows| rows.range(key..).next())
            .map(|(k, v)| k.row(v)))
    }

    fn iter(&self, col: Column) -> DbIterator<'_> {
        Box::new(self.rows(col).into_iter().map(Ok))
    }

    fn iter_rev(&self, col: Column) -> DbIterator<'_> {
        Box::new(self.rows(col).into_iter().rev().map(Ok))
    }
}

impl DbWriter for MemoryStore {
    type Batch = Vec<(Column, Key, Option<Vec<u8>>)>;

    fn create_batch(&self) -> Self::Batch {
        Vec::new()
    }

    fn batch_put(
        &self,
        batch: &mut Self::Batch,
        col: Column,
        key: &[u8],
        value: &[u8],
    ) -> Result<()> {
        batch.push((col, Key::new(col, key)?, Some(value.to_vec())));
        Ok(())
    }

    fn batch_delete(&self, batch: &mut Self::Batch, col: Column, key: &[u8]) -> Result<()> {
        batch.push((col, Key::new(col, key)?, None));
        Ok(())
    }

    fn commit_batch(&self, batch: Self::Batch) -> Result<()> {
        let mut columns = self.columns.write();
        for (col, key, value) in batch {
            let rows = columns.entry(col).or_default();
            match value {
                Some(v) => rows.insert(key, v),
                None => rows.remove(&key),
            };
        }
        Ok(())
    }

    fn put(&self, col: Column, key: &[u8], value: &[u8]) -> Result<()> {
        anyhow::ensure!(!self.reject_direct_put, "injected put failure");
        self.columns
            .write()
            .entry(col)
            .or_default()
            .insert(Key::new(col, key)?, value.to_vec());
        Ok(())
    }

    fn delete(&self, col: Column, key: &[u8]) -> Result<()> {
        let key = Key::new(col, key)?;
        if let Some(rows) = self.columns.write().get_mut(&col) {
            rows.remove(&key);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Config, Storage};
    use std::sync::Barrier;

    fn rocks() -> Storage {
        Storage::new(Config::new(crate::test_paths::new_path(
            "repository-backend",
        )))
        .unwrap()
    }

    fn check_order(db: &(impl DbReader + DbWriter), col: Column, order: &[u64; 3]) {
        for key in [256u64, 255, 258] {
            db.put(col, &key.to_le_bytes(), &key.to_be_bytes()).unwrap();
        }
        let row =
            |n: u64| -> KeyValueEntry { (Box::from(n.to_le_bytes()), Box::from(n.to_be_bytes())) };
        let rows = db.iter(col).collect::<Result<Vec<_>>>().unwrap();
        assert_eq!(rows, order.map(row));
        let reverse = db.iter_rev(col).collect::<Result<Vec<_>>>().unwrap();
        assert_eq!(reverse, rows.into_iter().rev().collect::<Vec<_>>());
        for key in *order {
            assert_eq!(
                db.get_at_or_before(col, &key.to_le_bytes()).unwrap(),
                Some(row(key))
            );
            assert_eq!(
                db.get_at_or_after(col, &key.to_le_bytes()).unwrap(),
                Some(row(key))
            );
        }
        assert_eq!(
            db.get_at_or_before(col, &257u64.to_le_bytes()).unwrap(),
            Some(row(256))
        );
        assert_eq!(
            db.get_at_or_after(col, &257u64.to_le_bytes()).unwrap(),
            Some(row(258))
        );
        assert_eq!(db.get_at_or_before(col, &0u64.to_le_bytes()).unwrap(), None);
        assert_eq!(
            db.get_at_or_after(col, &u64::MAX.to_le_bytes()).unwrap(),
            None
        );
    }

    #[test]
    fn seeks_and_iteration_match_rocksdb_column_order() {
        fn check(db: &(impl DbReader + DbWriter)) {
            check_order(db, Column::PeriodData, &[255, 256, 258]);
            check_order(db, Column::Status, &[256, 258, 255]);
        }
        check(&MemoryStore::default());
        check(&rocks());
    }

    fn check_batch_visibility(db: &(impl DbReader + DbWriter)) {
        let col = Column::Status;
        let write = |version: u8| {
            let mut batch = db.create_batch();
            for id in 0..32u8 {
                db.batch_delete(&mut batch, col, &[id]).unwrap();
                db.batch_put(&mut batch, col, &[id], &[version]).unwrap();
            }
            db.commit_batch(batch).unwrap();
        };
        let check = |iter: DbIterator<'_>| {
            let rows = iter.collect::<Result<Vec<_>>>().unwrap();
            assert_eq!(rows.len(), 32);
            let version = rows[0].1[0];
            for (id, (key, value)) in rows.iter().enumerate() {
                assert_eq!(key.as_ref(), &[id as u8]);
                assert_eq!(value.as_ref(), &[version]);
            }
            version
        };
        write(0);
        let pinned = db.iter(col);
        let start = Barrier::new(2);
        std::thread::scope(|writer_scope| {
            writer_scope.spawn(|| {
                start.wait();
                for version in 1..=64 {
                    write(version);
                }
            });
            start.wait();
            for _ in 0..64 {
                check(db.iter(col));
            }
        });
        assert_eq!(check(pinned), 0);
        assert_eq!(check(db.iter(col)), 64);
    }

    #[test]
    fn batch_readers_see_one_committed_version_on_both_backends() {
        check_batch_visibility(&MemoryStore::default());
        check_batch_visibility(&rocks());
    }
}
