use super::*;
use crate::db::DbIterator;
use std::collections::{BTreeMap, HashMap};
use std::sync::RwLock;

type MemoryColumns = HashMap<String, BTreeMap<Vec<u8>, Vec<u8>>>;

struct MockMetadataStore {
    data: RwLock<MemoryColumns>,
}

enum BatchOp {
    Put(Column, Vec<u8>, Vec<u8>),
    Delete(Column, Vec<u8>),
}

impl MockMetadataStore {
    fn new() -> Self {
        MockMetadataStore {
            data: RwLock::new(HashMap::new()),
        }
    }

    fn put(&self, col: Column, key: &[u8], value: &[u8]) {
        let mut data = self.data.write().unwrap();
        let cf = data.entry(col.name().to_string()).or_default();
        cf.insert(key.to_vec(), value.to_vec());
    }

    fn delete(&self, col: Column, key: &[u8]) {
        let mut data = self.data.write().unwrap();
        if let Some(cf) = data.get_mut(col.name()) {
            cf.remove(key);
        }
    }
}

impl DbReader for MockMetadataStore {
    type Slice<'a> = Vec<u8>;

    fn exist(&self, col: Column, key: &[u8]) -> Result<bool> {
        let data = self.data.read().unwrap();
        if let Some(cf) = data.get(col.name()) {
            Ok(cf.contains_key(key))
        } else {
            Ok(false)
        }
    }

    fn get<'a>(&'a self, col: Column, key: &[u8]) -> Result<Option<Self::Slice<'a>>> {
        let data = self.data.read().unwrap();
        if let Some(cf) = data.get(col.name()) {
            Ok(cf.get(key).cloned())
        } else {
            Ok(None)
        }
    }

    fn get_at_or_before(&self, col: Column, key: &[u8]) -> Result<Option<(Box<[u8]>, Box<[u8]>)>> {
        let data = self.data.read().unwrap();
        let Some(cf) = data.get(col.name()) else {
            return Ok(None);
        };
        let key = key.to_vec();
        Ok(cf
            .range(..=key)
            .next_back()
            .map(|(k, v)| (k.clone().into_boxed_slice(), v.clone().into_boxed_slice())))
    }

    fn get_at_or_after(&self, col: Column, key: &[u8]) -> Result<Option<(Box<[u8]>, Box<[u8]>)>> {
        let data = self.data.read().unwrap();
        let Some(cf) = data.get(col.name()) else {
            return Ok(None);
        };
        let key = key.to_vec();
        Ok(cf
            .range(key..)
            .next()
            .map(|(k, v)| (k.clone().into_boxed_slice(), v.clone().into_boxed_slice())))
    }

    fn iter<'a>(&'a self, col: Column) -> DbIterator<'a> {
        let data = self.data.read().unwrap();
        if let Some(cf) = data.get(col.name()) {
            let items: Vec<_> = cf
                .iter()
                .map(|(k, v)| Ok((k.clone().into_boxed_slice(), v.clone().into_boxed_slice())))
                .collect();
            Box::new(items.into_iter())
        } else {
            Box::new(std::iter::empty())
        }
    }

    fn iter_rev<'a>(&'a self, col: Column) -> DbIterator<'a> {
        let data = self.data.read().unwrap();
        if let Some(cf) = data.get(col.name()) {
            let items: Vec<_> = cf
                .iter()
                .rev()
                .map(|(k, v)| Ok((k.clone().into_boxed_slice(), v.clone().into_boxed_slice())))
                .collect();
            Box::new(items.into_iter())
        } else {
            Box::new(std::iter::empty())
        }
    }
}

impl DbWriter for MockMetadataStore {
    type Batch = Vec<BatchOp>;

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
        batch.push(BatchOp::Put(col, key.to_vec(), value.to_vec()));
        Ok(())
    }

    fn batch_delete(&self, batch: &mut Self::Batch, col: Column, key: &[u8]) -> Result<()> {
        batch.push(BatchOp::Delete(col, key.to_vec()));
        Ok(())
    }

    fn commit_batch(&self, batch: Self::Batch) -> Result<()> {
        for op in batch {
            match op {
                BatchOp::Put(col, key, value) => MockMetadataStore::put(self, col, &key, &value),
                BatchOp::Delete(col, key) => MockMetadataStore::delete(self, col, &key),
            }
        }
        Ok(())
    }

    fn put(&self, col: Column, key: &[u8], value: &[u8]) -> Result<()> {
        MockMetadataStore::put(self, col, key, value);
        Ok(())
    }

    fn delete(&self, col: Column, key: &[u8]) -> Result<()> {
        MockMetadataStore::delete(self, col, key);
        Ok(())
    }
}

#[test]
fn test_genesis_hash_bytes() {
    let db = Arc::new(MockMetadataStore::new());
    let repo = MetadataRepository::new(db.clone());
    let genesis = vec![0xAB; 32];

    assert_eq!(repo.genesis_hash().unwrap(), None);
    db.put(Column::Genesis, &SINGLE_VALUE_KEY, &genesis);
    assert_eq!(repo.genesis_hash().unwrap(), Some(genesis));
}

#[test]
fn test_last_sortition_params_changes_rlp_order_and_limit() {
    let db = Arc::new(MockMetadataStore::new());
    let repo = MetadataRepository::new(db.clone());

    db.put(Column::SortitionParamsChange, &1u64.to_le_bytes(), &[0xA1]);
    db.put(Column::SortitionParamsChange, &3u64.to_le_bytes(), &[0xA3]);
    db.put(Column::SortitionParamsChange, &5u64.to_le_bytes(), &[0xA5]);

    assert_eq!(
        repo.last_sortition_params_changes_rlp(2).unwrap(),
        vec![vec![0xA3], vec![0xA5]]
    );
    assert!(
        repo.last_sortition_params_changes_rlp(0)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn test_params_change_for_period_rlp() {
    let db = Arc::new(MockMetadataStore::new());
    let repo = MetadataRepository::new(db.clone());

    db.put(Column::SortitionParamsChange, &2u64.to_le_bytes(), &[0xB2]);
    db.put(Column::SortitionParamsChange, &4u64.to_le_bytes(), &[0xB4]);

    assert_eq!(repo.params_change_for_period_rlp(1).unwrap(), None);
    assert_eq!(
        repo.params_change_for_period_rlp(2).unwrap(),
        Some(vec![0xB2])
    );
    assert_eq!(
        repo.params_change_for_period_rlp(3).unwrap(),
        Some(vec![0xB2])
    );
    assert_eq!(
        repo.params_change_for_period_rlp(4).unwrap(),
        Some(vec![0xB4])
    );
    assert_eq!(
        repo.params_change_for_period_rlp(7).unwrap(),
        Some(vec![0xB4])
    );
}

#[test]
fn test_status_field() {
    let db = Arc::new(MockMetadataStore::new());
    let repo = MetadataRepository::new(db.clone());

    assert_eq!(repo.status_field(1).unwrap(), 0);
    db.put(Column::Status, &[1], &42u64.to_le_bytes());
    assert_eq!(repo.status_field(1).unwrap(), 42);
}

#[test]
fn test_period_lambda() {
    let db = Arc::new(MockMetadataStore::new());
    let repo = MetadataRepository::new(db.clone());

    db.put(
        Column::PeriodLambda,
        &2u64.to_le_bytes(),
        &11u32.to_le_bytes(),
    );
    db.put(
        Column::PeriodLambda,
        &5u64.to_le_bytes(),
        &22u32.to_le_bytes(),
    );

    assert_eq!(repo.period_lambda(2, false).unwrap(), Some(11));
    assert_eq!(repo.period_lambda(3, false).unwrap(), None);

    assert_eq!(repo.period_lambda(1, true).unwrap(), None);
    assert_eq!(repo.period_lambda(2, true).unwrap(), Some(11));
    assert_eq!(repo.period_lambda(4, true).unwrap(), Some(11));
    assert_eq!(repo.period_lambda(5, true).unwrap(), Some(22));
    assert_eq!(repo.period_lambda(9, true).unwrap(), Some(22));
}

#[test]
fn test_rounds_count_dynamic_lambda() {
    let db = Arc::new(MockMetadataStore::new());
    let repo = MetadataRepository::new(db.clone());

    assert_eq!(repo.rounds_count_dynamic_lambda().unwrap(), 0);
    db.put(
        Column::RoundsCountDynamicLambda,
        &SINGLE_VALUE_KEY,
        &9u32.to_le_bytes(),
    );
    assert_eq!(repo.rounds_count_dynamic_lambda().unwrap(), 9);
}

#[test]
fn test_block_rewards_stats_rlp() {
    let db = Arc::new(MockMetadataStore::new());
    let repo = MetadataRepository::new(db.clone());

    db.put(Column::BlockRewardsStats, &3u64.to_le_bytes(), &[0xC3]);
    db.put(Column::BlockRewardsStats, &7u64.to_le_bytes(), &[0xC7]);

    assert_eq!(
        repo.block_rewards_stats_rlp().unwrap(),
        vec![(3u64, vec![0xC3]), (7u64, vec![0xC7])]
    );
}

#[test]
fn test_metadata_batch_writers_commit_legacy_rows() {
    let db = Arc::new(MockMetadataStore::new());
    let repo = MetadataRepository::new(db.clone());
    let mut batch = db.create_batch();

    repo.write_status_field_in_batch(&mut batch, 2, 11).unwrap();
    repo.write_sortition_params_change_in_batch(&mut batch, 3, &[0xA3])
        .unwrap();
    repo.write_period_lambda_in_batch(&mut batch, 5, 42)
        .unwrap();
    repo.write_rounds_count_dynamic_lambda_in_batch(&mut batch, 9)
        .unwrap();
    repo.write_block_rewards_stats_in_batch(&mut batch, 7, &[0xC7])
        .unwrap();

    db.commit_batch(batch).unwrap();

    assert_eq!(repo.status_field(2).unwrap(), 11);
    assert_eq!(
        repo.params_change_for_period_rlp(3).unwrap(),
        Some(vec![0xA3])
    );
    assert_eq!(repo.period_lambda(5, false).unwrap(), Some(42));
    assert_eq!(repo.rounds_count_dynamic_lambda().unwrap(), 9);
    assert_eq!(
        repo.block_rewards_stats_rlp().unwrap(),
        vec![(7u64, vec![0xC7])]
    );
}
