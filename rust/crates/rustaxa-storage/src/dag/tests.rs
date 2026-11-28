use super::*;
use crate::db::{DbIterator, DbWriter};
use rlp::RlpStream;
use std::collections::{BTreeMap, HashMap};
use std::sync::RwLock;

// In-memory mock implementation
type MemoryColumns = HashMap<String, BTreeMap<Vec<u8>, Vec<u8>>>;

struct MockDagStore {
    data: RwLock<MemoryColumns>,
}

enum MockBatchOp {
    Put(Column, Vec<u8>, Vec<u8>),
    Delete(Column, Vec<u8>),
}

impl MockDagStore {
    fn new() -> Self {
        MockDagStore {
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

impl DbReader for MockDagStore {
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
            // We need to clone the data because we can't manually keep the lock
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
            // We need to clone the data because we can't manually keep the lock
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

impl DbWriter for MockDagStore {
    type Batch = Vec<MockBatchOp>;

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
        batch.push(MockBatchOp::Put(col, key.to_vec(), value.to_vec()));
        Ok(())
    }

    fn batch_delete(&self, batch: &mut Self::Batch, col: Column, key: &[u8]) -> Result<()> {
        batch.push(MockBatchOp::Delete(col, key.to_vec()));
        Ok(())
    }

    fn commit_batch(&self, batch: Self::Batch) -> Result<()> {
        for op in batch {
            match op {
                MockBatchOp::Put(col, key, value) => self.put(col, &key, &value),
                MockBatchOp::Delete(col, key) => self.delete(col, &key),
            }
        }
        Ok(())
    }

    fn put(&self, col: Column, key: &[u8], value: &[u8]) -> Result<()> {
        MockDagStore::put(self, col, key, value);
        Ok(())
    }

    fn delete(&self, col: Column, key: &[u8]) -> Result<()> {
        MockDagStore::delete(self, col, key);
        Ok(())
    }
}

struct ErrorDagStore;

impl DbReader for ErrorDagStore {
    type Slice<'a> = Vec<u8>;

    fn exist(&self, _col: Column, _key: &[u8]) -> Result<bool> {
        Err(StorageError::Dag("exist failed".to_string()).into())
    }

    fn get<'a>(&'a self, _col: Column, _key: &[u8]) -> Result<Option<Self::Slice<'a>>> {
        Ok(None)
    }

    fn get_at_or_before(
        &self,
        _col: Column,
        _key: &[u8],
    ) -> Result<Option<(Box<[u8]>, Box<[u8]>)>> {
        Ok(None)
    }

    fn get_at_or_after(&self, _col: Column, _key: &[u8]) -> Result<Option<(Box<[u8]>, Box<[u8]>)>> {
        Ok(None)
    }

    fn iter<'a>(&'a self, _col: Column) -> DbIterator<'a> {
        Box::new(std::iter::empty())
    }

    fn iter_rev<'a>(&'a self, _col: Column) -> DbIterator<'a> {
        Box::new(std::iter::empty())
    }
}

fn create_dummy_dag_block_rlp() -> Vec<u8> {
    let mut stream = RlpStream::new_list(8);
    stream.append(&H256::zero()); // pivot
    stream.append(&10u64); // level
    stream.append(&123456789u64); // timestamp
    stream.append(&vec![1u8, 2, 3]); // vdf
    stream.begin_list(0); // tips
    stream.begin_list(0); // transactions
    stream.append(&vec![0u8; 65]); // signature
    stream.append(&1000u64); // gas_estimation
    stream.out().to_vec()
}

fn create_compact_dag_block_rlp() -> Vec<u8> {
    let mut stream = RlpStream::new_list(7);
    stream.append(&H256::zero()); // pivot
    stream.append(&10u64); // level
    stream.append(&123456789u64); // timestamp
    stream.append(&vec![1u8, 2, 3]); // vdf
    stream.begin_list(0); // tips
    stream.append(&vec![0u8; 65]); // signature
    stream.append(&1000u64); // gas_estimation
    stream.out().to_vec()
}

fn status_u64(db: &MockDagStore, field: StatusField) -> u64 {
    let bytes = db
        .get(Column::Status, &[field as u8])
        .unwrap()
        .expect("status field");
    let mut value = [0u8; 8];
    value.copy_from_slice(&bytes);
    u64::from_le_bytes(value)
}

#[test]
fn test_dag_block_found() {
    let db = Arc::new(MockDagStore::new());
    let repo = DagRepository::new(db.clone());

    let block_hash = H256::random();
    let block_rlp = create_dummy_dag_block_rlp();

    db.put(Column::DagBlocks, block_hash.as_bytes(), &block_rlp);

    let result = repo.by_hash(block_hash);
    assert!(result.is_ok());
    let block = result.unwrap();
    assert_eq!(block.level, 10);
    assert_eq!(block.timestamp, 123456789);
}

#[test]
fn test_finalized_dag_block_bundle_reconstructs_full_rlp() {
    let db = Arc::new(MockDagStore::new());
    let repo = DagRepository::new(db.clone());

    let block_hash = H256::random();
    let period = 7u64;
    let position = 0u32;
    let transactions = vec![H256::from_low_u64_be(1), H256::from_low_u64_be(2)];

    let mut period_lookup = RlpStream::new_list(2);
    period_lookup.append(&period);
    period_lookup.append(&position);
    db.put(
        Column::DagBlockPeriod,
        block_hash.as_bytes(),
        period_lookup.out().as_ref(),
    );

    let compact_block = create_compact_dag_block_rlp();
    let mut bundle = RlpStream::new_list(3);
    bundle.begin_list(transactions.len());
    for hash in &transactions {
        bundle.append(hash);
    }
    bundle.begin_list(1);
    bundle.begin_list(transactions.len());
    for idx in 0..transactions.len() {
        bundle.append(&idx);
    }
    bundle.begin_list(1);
    bundle.append_raw(&compact_block, 1);
    let bundle = bundle.out();

    let mut period_data = RlpStream::new_list(3);
    period_data.begin_list(0);
    period_data.begin_list(0);
    period_data.append_raw(bundle.as_ref(), 1);
    db.put(
        Column::PeriodData,
        &period.to_le_bytes(),
        period_data.out().as_ref(),
    );

    let full_rlp = repo.by_hash_rlp_optional(block_hash).unwrap().unwrap();
    let full = rlp::Rlp::new(&full_rlp);

    assert_eq!(full.item_count().unwrap(), 8);
    let decoded_transactions: Vec<H256> = full.list_at(5).unwrap();
    assert_eq!(decoded_transactions, transactions);
    assert_eq!(full.val_at::<Vec<u8>>(6).unwrap(), vec![0u8; 65]);
    assert_eq!(full.val_at::<u64>(7).unwrap(), 1000u64);
}

#[test]
fn test_dag_block_not_found() {
    let db = Arc::new(MockDagStore::new());
    let repo = DagRepository::new(db.clone());

    let block_hash = H256::random();
    let result = repo.by_hash(block_hash);
    assert!(result.is_err());
    let err = result.err().unwrap();
    assert!(err.to_string().contains("DAG block not found"));

    let optional = repo.by_hash_rlp_optional(block_hash).unwrap();
    assert!(optional.is_none());
}

#[test]
fn test_mock_dag_store_exist() {
    let db = MockDagStore::new();
    let key = H256::from_low_u64_be(7);

    assert!(!db.exist(Column::DagBlocks, key.as_bytes()).unwrap());

    db.put(Column::DagBlocks, key.as_bytes(), &[]);

    assert!(db.exist(Column::DagBlocks, key.as_bytes()).unwrap());
    assert!(!db.exist(Column::DagBlockPeriod, key.as_bytes()).unwrap());
}

#[test]
fn test_dag_block_period() {
    let db = Arc::new(MockDagStore::new());
    let repo = DagRepository::new(db.clone());

    let block_hash = H256::random();
    let period = 5u64;
    let position = 2u32;

    let mut stream = RlpStream::new_list(2);
    stream.append(&period);
    stream.append(&position);
    let data = stream.out().to_vec();

    db.put(Column::DagBlockPeriod, block_hash.as_bytes(), &data);

    let result = repo.period(block_hash);
    assert!(result.is_ok());
    assert_eq!(result.unwrap(), (period, position));

    let optional = repo.period_optional(block_hash).unwrap();
    assert_eq!(optional, Some((period, position)));
}

#[test]
fn test_dag_block_period_batch_write_waits_for_commit() {
    let db = Arc::new(MockDagStore::new());
    let repo = DagRepository::new(db.clone());

    let block_hash = H256::random();
    let period = 6u64;
    let position = 3u32;

    let mut batch = DbWriter::create_batch(db.as_ref());
    repo.write_period_in_batch(&mut batch, block_hash, period, position)
        .unwrap();

    assert_eq!(repo.period_optional(block_hash).unwrap(), None);

    DbWriter::commit_batch(db.as_ref(), batch).unwrap();

    assert_eq!(
        repo.period_optional(block_hash).unwrap(),
        Some((period, position))
    );
}

#[test]
fn test_dag_block_batch_write_waits_for_commit_and_removes() {
    let db = Arc::new(MockDagStore::new());
    let repo = DagRepository::new(db.clone());

    let block_hash = H256::random();
    let block_rlp = create_dummy_dag_block_rlp();
    let level = 10u64;

    let mut batch = DbWriter::create_batch(db.as_ref());
    repo.write_in_batch(&mut batch, block_hash, level, &block_rlp, 3, 7)
        .unwrap();

    assert!(!repo.exists(block_hash).unwrap());
    assert!(repo.hashes_at_level(level).unwrap().is_empty());

    DbWriter::commit_batch(db.as_ref(), batch).unwrap();

    assert!(repo.exists(block_hash).unwrap());
    assert_eq!(repo.hashes_at_level(level).unwrap(), vec![block_hash]);
    assert_eq!(status_u64(&db, StatusField::DagBlkCount), 3);
    assert_eq!(status_u64(&db, StatusField::DagEdgeCount), 7);

    let mut remove_batch = DbWriter::create_batch(db.as_ref());
    repo.remove_in_batch(&mut remove_batch, block_hash).unwrap();
    assert!(repo.exists(block_hash).unwrap());

    DbWriter::commit_batch(db.as_ref(), remove_batch).unwrap();
    assert!(!repo.exists(block_hash).unwrap());
}

#[test]
fn test_dag_counter_batch_merges_same_level_updates() {
    let db = Arc::new(MockDagStore::new());
    let repo = DagRepository::new(db.clone());

    let level = 11u64;
    let existing_hash = H256::from_low_u64_be(1);
    let new_hash_a = H256::from_low_u64_be(2);
    let new_hash_b = H256::from_low_u64_be(3);

    let mut existing_stream = RlpStream::new_list(1);
    existing_stream.append(&existing_hash);
    db.put(
        Column::DagBlocksLevel,
        &level.to_le_bytes(),
        existing_stream.out().as_ref(),
    );

    let updates = vec![(new_hash_a, level, 2), (new_hash_b, level, 4)];
    let mut batch = DbWriter::create_batch(db.as_ref());
    repo.update_counters_in_batch(&mut batch, &updates, 12, 21)
        .unwrap();

    assert_eq!(repo.hashes_at_level(level).unwrap(), vec![existing_hash]);

    DbWriter::commit_batch(db.as_ref(), batch).unwrap();

    assert_eq!(
        repo.hashes_at_level(level).unwrap(),
        vec![existing_hash, new_hash_a, new_hash_b]
    );
    assert_eq!(status_u64(&db, StatusField::DagBlkCount), 12);
    assert_eq!(status_u64(&db, StatusField::DagEdgeCount), 21);
}

#[test]
fn test_dag_block_period_missing_optional() {
    let db = Arc::new(MockDagStore::new());
    let repo = DagRepository::new(db);

    let missing = repo.period_optional(H256::random()).unwrap();
    assert!(missing.is_none());
}

#[test]
fn test_blocks_by_level() {
    let db = Arc::new(MockDagStore::new());
    let repo = DagRepository::new(db.clone());

    let level = 5u64;
    let hashes = vec![H256::random(), H256::random()];

    let mut stream = RlpStream::new_list(hashes.len());
    for h in &hashes {
        stream.append(h);
    }
    let data = stream.out().to_vec();

    db.put(Column::DagBlocksLevel, &level.to_le_bytes(), &data);

    let result = repo.hashes_at_level(level);
    assert!(result.is_ok());
    assert_eq!(result.unwrap(), hashes);

    // Test non-existent level
    let result = repo.hashes_at_level(level + 1);
    assert!(result.is_ok());
    assert!(result.unwrap().is_empty());
}

#[test]
fn test_last_blocks_level() {
    let db = Arc::new(MockDagStore::new());
    let repo = DagRepository::new(db.clone());

    // Insert levels 1, 5, 10
    let levels = vec![1u64, 5, 10];
    for l in levels {
        db.put(Column::DagBlocksLevel, &l.to_le_bytes(), &[]);
    }

    let result = repo.last_level();
    assert!(result.is_ok());
    assert_eq!(result.unwrap(), 10);
}

#[test]
fn test_dag_blocks_at_level() {
    let db = Arc::new(MockDagStore::new());
    let repo = DagRepository::new(db.clone());

    // Level 10: 2 blocks
    let level10 = 10u64;
    let hashes10 = vec![H256::random(), H256::random()];
    let mut s10 = RlpStream::new_list(hashes10.len());
    for h in &hashes10 {
        s10.append(h);
    }
    db.put(Column::DagBlocksLevel, &level10.to_le_bytes(), &s10.out());

    // Level 11: 1 block
    let level11 = 11u64;
    let hashes11 = vec![H256::random()];
    let mut s11 = RlpStream::new_list(hashes11.len());
    for h in &hashes11 {
        s11.append(h);
    }
    db.put(Column::DagBlocksLevel, &level11.to_le_bytes(), &s11.out());

    // Level 12: 0 blocks (empty entry - implicitly handled by mock key not found or empty value)
    // Note: Mock iterators work on BTreeMap which sorts by Key (bytes).

    // Fetch 3 levels starting from 10
    let result = repo.hashes_at_level_range(10, 3);
    assert!(result.is_ok());
    let all_hashes = result.unwrap();
    // Should contain hashes from 10 and 11
    assert_eq!(all_hashes.len(), 3);
    assert_eq!(all_hashes[0], hashes10[0]);
    assert_eq!(all_hashes[1], hashes10[1]);
    assert_eq!(all_hashes[2], hashes11[0]);
}

#[test]
fn test_dag_block_in_db() {
    let db = Arc::new(MockDagStore::new());
    let repo = DagRepository::new(db.clone());
    let block_hash = H256::random();
    let block_hash_finalized = H256::random();

    // Initially not in DB
    assert!(!repo.exists(block_hash).unwrap());

    // Add to DagBlocks (non-finalized)
    db.put(Column::DagBlocks, block_hash.as_bytes(), &[]);
    assert!(repo.exists(block_hash).unwrap());

    // Add to DagBlockPeriod (finalized)
    db.put(Column::DagBlockPeriod, block_hash_finalized.as_bytes(), &[]);
    assert!(repo.exists(block_hash_finalized).unwrap());
}

#[test]
fn test_dag_block_in_db_propagates_exist_error() {
    let repo = DagRepository::new(Arc::new(ErrorDagStore));
    let err = repo.exists(H256::from_low_u64_be(9)).unwrap_err();

    assert!(err.to_string().contains("exist failed"));
}

#[test]
fn test_proposal_period_for_dag_level() {
    let db = Arc::new(MockDagStore::new());
    let repo = DagRepository::new(db.clone());

    // Initially not set
    assert!(repo.proposal_period_at_level(10).unwrap().is_none());

    // Map is sparse and lookup should return first key >= requested level.
    db.put(
        Column::ProposalPeriodLevelsMap,
        &100u64.to_le_bytes(),
        &0u64.to_le_bytes(),
    );
    db.put(
        Column::ProposalPeriodLevelsMap,
        &103u64.to_le_bytes(),
        &1u64.to_le_bytes(),
    );
    db.put(
        Column::ProposalPeriodLevelsMap,
        &106u64.to_le_bytes(),
        &3u64.to_le_bytes(),
    );

    assert_eq!(repo.proposal_period_at_level(5).unwrap(), Some(0));
    assert_eq!(repo.proposal_period_at_level(100).unwrap(), Some(0));
    assert_eq!(repo.proposal_period_at_level(101).unwrap(), Some(1));
    assert_eq!(repo.proposal_period_at_level(103).unwrap(), Some(1));
    assert_eq!(repo.proposal_period_at_level(105).unwrap(), Some(3));
    assert_eq!(repo.proposal_period_at_level(106).unwrap(), Some(3));
    assert!(repo.proposal_period_at_level(107).unwrap().is_none());
}

#[test]
fn test_proposal_period_batch_write_waits_for_commit() {
    let db = Arc::new(MockDagStore::new());
    let repo = DagRepository::new(db.clone());

    let mut batch = DbWriter::create_batch(db.as_ref());
    repo.write_proposal_period_at_level_in_batch(&mut batch, 200, 9)
        .unwrap();

    assert!(repo.proposal_period_at_level(200).unwrap().is_none());

    DbWriter::commit_batch(db.as_ref(), batch).unwrap();

    assert_eq!(repo.proposal_period_at_level(199).unwrap(), Some(9));
    assert_eq!(repo.proposal_period_at_level(200).unwrap(), Some(9));
    assert!(repo.proposal_period_at_level(201).unwrap().is_none());
}

#[test]
fn test_nonfinalized_dag_blocks() {
    let db = Arc::new(MockDagStore::new());
    let repo = DagRepository::new(db.clone());

    // Create 2 blocks at same level
    let block1_hash = H256::random();
    let block1 = create_dummy_dag_block_rlp(); // Assumes level 10 inside dummy

    let block2_hash = H256::random();
    let block2 = create_dummy_dag_block_rlp(); // Assumes level 10 inside dummy

    // Adjust dummy creation helper or just patch bytes?
    // create_dummy_dag_block_rlp creates block with level 10.
    // We can use it directly.

    db.put(Column::DagBlocks, block1_hash.as_bytes(), &block1);
    db.put(Column::DagBlocks, block2_hash.as_bytes(), &block2);

    let result = repo.non_finalized().unwrap();
    assert_eq!(result.len(), 1); // 1 level
    assert_eq!(result.get(&10).unwrap().len(), 2);
}
