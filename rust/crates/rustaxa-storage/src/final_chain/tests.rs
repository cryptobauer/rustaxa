use super::*;
use crate::db::DbIterator;
use std::collections::{BTreeMap, HashMap};
use std::sync::RwLock;

type MemoryColumns = HashMap<String, BTreeMap<Vec<u8>, Vec<u8>>>;

struct MockFinalChainStore {
    data: RwLock<MemoryColumns>,
}

enum BatchOp {
    Put(Column, Vec<u8>, Vec<u8>),
    Delete(Column, Vec<u8>),
}

impl MockFinalChainStore {
    fn new() -> Self {
        MockFinalChainStore {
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

impl DbReader for MockFinalChainStore {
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

impl DbWriter for MockFinalChainStore {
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
                BatchOp::Put(col, key, value) => MockFinalChainStore::put(self, col, &key, &value),
                BatchOp::Delete(col, key) => MockFinalChainStore::delete(self, col, &key),
            }
        }
        Ok(())
    }

    fn put(&self, col: Column, key: &[u8], value: &[u8]) -> Result<()> {
        MockFinalChainStore::put(self, col, key, value);
        Ok(())
    }

    fn delete(&self, col: Column, key: &[u8]) -> Result<()> {
        MockFinalChainStore::delete(self, col, key);
        Ok(())
    }
}

#[test]
fn test_meta_value() {
    let db = Arc::new(MockFinalChainStore::new());
    let repo = FinalChainRepository::new(db.clone());
    db.put(
        Column::FinalChainMeta,
        &1u32.to_le_bytes(),
        &77u64.to_le_bytes(),
    );

    let result = repo.meta_value(1).unwrap();
    assert_eq!(result, Some(77u64.to_le_bytes().to_vec()));
}

#[test]
fn retained_snapshot_scan_preserves_sparse_numeric_history_and_rejects_corrupt_keys() {
    let db = Arc::new(MockFinalChainStore::new());
    let repo = FinalChainRepository::new(db.clone());
    for period in [25_706_894, 1, 256, 255, 25_707_000, 0] {
        db.put(
            Column::FinalChainMeta,
            &FinalChainRepository::<MockFinalChainStore>::dpos_snapshot_key(period),
            &period.to_le_bytes(),
        );
        db.put(
            Column::FinalChainMeta,
            &FinalChainRepository::<MockFinalChainStore>::account_snapshot_key(period),
            &period.to_le_bytes(),
        );
    }
    db.put(Column::FinalChainMeta, b"unrelated", b"metadata");
    let expected = vec![1, 255, 256, 25_706_894];
    assert_eq!(
        repo.retained_dpos_snapshots_through(25_706_894)
            .unwrap()
            .iter()
            .map(|(period, _)| *period)
            .collect::<Vec<_>>(),
        expected
    );
    assert_eq!(
        repo.retained_account_snapshots_through(25_706_894)
            .unwrap()
            .iter()
            .map(|(period, _)| *period)
            .collect::<Vec<_>>(),
        expected
    );
    let [accounts, dpos] = repo.retained_snapshot_rows_through(25_706_894).unwrap();
    assert_eq!(
        accounts,
        repo.retained_account_snapshots_through(25_706_894).unwrap()
    );
    assert_eq!(
        dpos,
        repo.retained_dpos_snapshots_through(25_706_894).unwrap()
    );
    let malformed = [
        FinalChainRepository::<MockFinalChainStore>::DPOS_SNAPSHOT_KEY_PREFIX,
        &[1, 2],
    ]
    .concat();
    db.put(Column::FinalChainMeta, &malformed, b"corrupt");
    assert!(repo.retained_snapshot_rows_through(25_706_894).is_err());
    assert!(repo.retained_dpos_snapshots_through(25_706_894).is_err());
    assert!(repo.retained_account_snapshots_through(25_706_894).is_ok());
}

#[test]
fn test_dpos_snapshot_raw_uses_rust_prefixed_meta_key() {
    let db = Arc::new(MockFinalChainStore::new());
    let repo = FinalChainRepository::new(db.clone());
    let snapshot = vec![0xc0];
    db.put(
        Column::FinalChainMeta,
        &FinalChainRepository::<MockFinalChainStore>::dpos_snapshot_key(7),
        &snapshot,
    );

    assert_eq!(repo.dpos_snapshot_raw(7).unwrap(), Some(snapshot));
    assert_eq!(repo.dpos_snapshot_raw(8).unwrap(), None);
}

#[test]
fn test_account_snapshot_raw_uses_rust_prefixed_meta_key() {
    let db = Arc::new(MockFinalChainStore::new());
    let repo = FinalChainRepository::new(db.clone());
    let snapshot = vec![0xc0];
    db.put(
        Column::FinalChainMeta,
        &FinalChainRepository::<MockFinalChainStore>::account_snapshot_key(7),
        &snapshot,
    );

    assert_eq!(repo.account_snapshot_raw(7).unwrap(), Some(snapshot));
    assert_eq!(repo.account_snapshot_raw(8).unwrap(), None);
}

#[test]
fn test_external_evm_pending_publication_marker_round_trips_and_deletes() {
    let db = Arc::new(MockFinalChainStore::new());
    let repo = FinalChainRepository::new(db.clone());

    repo.write_external_evm_pending_publication(FinalChainExternalEvmPendingPublication {
        payload: b"pending-publication",
    })
    .unwrap();
    assert_eq!(
        repo.external_evm_pending_publication_raw().unwrap(),
        Some(b"pending-publication".to_vec())
    );

    repo.delete_external_evm_pending_publication().unwrap();
    assert_eq!(repo.external_evm_pending_publication_raw().unwrap(), None);
}

#[test]
fn test_block_header_raw() {
    let db = Arc::new(MockFinalChainStore::new());
    let repo = FinalChainRepository::new(db.clone());
    db.put(
        Column::FinalChainBlkByNumber,
        &12u64.to_le_bytes(),
        b"header",
    );

    let result = repo.block_header_raw(12).unwrap();
    assert_eq!(result, Some(b"header".to_vec()));
}

#[test]
fn test_block_hash_by_number() {
    let db = Arc::new(MockFinalChainStore::new());
    let repo = FinalChainRepository::new(db.clone());
    let hash = vec![0xAB; 32];
    db.put(
        Column::FinalChainBlkHashByNumber,
        &9u64.to_le_bytes(),
        &hash,
    );

    let result = repo.block_hash_by_number(9).unwrap();
    assert_eq!(result, Some(hash));
}

#[test]
fn prune_block_indexes_removes_only_history_below_retained_block() {
    let db = Arc::new(MockFinalChainStore::new());
    let repo = FinalChainRepository::new(db.clone());
    for number in 0u64..=3 {
        let hash = H256::from_low_u64_be(number + 10);
        db.put(
            Column::FinalChainBlkByNumber,
            &number.to_le_bytes(),
            &[number as u8],
        );
        db.put(
            Column::FinalChainBlkHashByNumber,
            &number.to_le_bytes(),
            hash.as_bytes(),
        );
        db.put(
            Column::FinalChainBlkNumberByHash,
            hash.as_bytes(),
            &number.to_le_bytes(),
        );
    }

    assert_eq!(repo.prune_block_indexes_before(3).unwrap(), 2);
    assert!(repo.block_header_raw(1).unwrap().is_none());
    assert!(repo.block_header_raw(2).unwrap().is_none());
    assert!(repo.block_header_raw(0).unwrap().is_some());
    assert!(repo.block_header_raw(3).unwrap().is_some());
    assert!(
        repo.block_number_by_hash(H256::from_low_u64_be(11))
            .unwrap()
            .is_none()
    );
}

#[test]
fn test_block_number_by_hash() {
    let db = Arc::new(MockFinalChainStore::new());
    let repo = FinalChainRepository::new(db.clone());
    let hash = H256::from_low_u64_be(0x1234);
    db.put(
        Column::FinalChainBlkNumberByHash,
        hash.as_bytes(),
        &44u64.to_le_bytes(),
    );

    let result = repo.block_number_by_hash(hash).unwrap();
    assert_eq!(result, Some(44u64.to_le_bytes().to_vec()));
}

#[test]
fn test_log_blooms_chunk_raw() {
    let db = Arc::new(MockFinalChainStore::new());
    let repo = FinalChainRepository::new(db.clone());
    let chunk_id = H256::from_low_u64_be(0x3333);
    db.put(
        Column::FinalChainLogBloomsIndex,
        chunk_id.as_bytes(),
        b"chunk",
    );

    let result = repo.log_blooms_chunk_raw(chunk_id).unwrap();
    assert_eq!(result, Some(b"chunk".to_vec()));
}

#[test]
fn test_log_bloom_chunk_id_matches_legacy_integer_mapping() {
    assert_eq!(
        final_chain_log_bloom_chunk_id(1, 2).unwrap(),
        H256::from_low_u64_be(0x1ff)
    );
}

#[test]
fn test_log_bloom_chunk_codec_round_trips_and_rejects_malformed_entries() {
    let mut chunk = zero_final_chain_log_bloom_chunk();
    chunk[3].as_mut_bytes()[17] = 0x80;
    chunk[3].as_mut_bytes()[99] = 0x02;

    let encoded = encode_final_chain_log_bloom_chunk(&chunk);
    let decoded = decode_final_chain_log_bloom_chunk(Some(&encoded)).unwrap();
    assert_eq!(decoded, chunk);
    assert_eq!(
        decode_final_chain_log_bloom_chunk(None).unwrap(),
        zero_final_chain_log_bloom_chunk()
    );

    let mut malformed = rlp::RlpStream::new_list(FINAL_CHAIN_BLOOM_INDEX_SIZE);
    for index in 0..FINAL_CHAIN_BLOOM_INDEX_SIZE {
        let len = if index == 4 {
            FINAL_CHAIN_LOG_BLOOM_BYTES - 1
        } else {
            FINAL_CHAIN_LOG_BLOOM_BYTES
        };
        malformed.append(&vec![0u8; len]);
    }
    assert!(decode_final_chain_log_bloom_chunk(Some(&malformed.out())).is_err());
}

#[test]
fn test_write_conformance_lookup_rows_commits_expected_raw_indexes() {
    let db = Arc::new(MockFinalChainStore::new());
    let repo = FinalChainRepository::new(db.clone());
    let block_hash = H256::from_low_u64_be(0x6161);
    let receipt_hash = H256::from_low_u64_be(0x6262);
    let blooms_chunk = H256::from_low_u64_be(0x6363);

    repo.write_conformance_lookup_rows(
        99,
        b"meta",
        42,
        block_hash,
        b"blk",
        receipt_hash,
        b"rcp",
        blooms_chunk,
        b"blm",
        15,
        &[0xc0],
    )
    .unwrap();

    assert_eq!(repo.meta_value(99).unwrap(), Some(b"meta".to_vec()));
    assert_eq!(repo.block_header_raw(42).unwrap(), Some(b"blk".to_vec()));
    assert_eq!(
        repo.block_hash_by_number(42).unwrap(),
        Some(block_hash.as_bytes().to_vec())
    );
    assert_eq!(
        repo.block_number_by_hash(block_hash).unwrap(),
        Some(42u64.to_le_bytes().to_vec())
    );
    assert_eq!(
        repo.receipt_by_trx_hash(receipt_hash).unwrap(),
        Some(b"rcp".to_vec())
    );
    assert_eq!(
        repo.log_blooms_chunk_raw(blooms_chunk).unwrap(),
        Some(b"blm".to_vec())
    );
    assert_eq!(
        db.get(Column::FinalChainReceiptByPeriod, &15u64.to_le_bytes())
            .unwrap()
            .map(|value| value.to_vec()),
        Some(vec![0xc0])
    );
}

#[test]
fn block_publication_stays_private_until_commit() {
    let db = Arc::new(MockFinalChainStore::new());
    let repo = FinalChainRepository::new(db.clone());
    let block =
        || FinalChainBlockPublication::new(7, H256::from_low_u64_be(9), b"header", b"receipts");
    let rejected = FinalChainBlockPublication {
        proposal_period_dag_level_update: Some(FinalChainProposalPeriodDagLevelUpdate {
            level: 8,
            period: 6,
        }),
        ..block()
    };
    assert!(repo.write_block(rejected).is_err());
    let batch = repo.prepare_block(block()).unwrap();
    assert_eq!(repo.block_header_raw(7).unwrap(), None);
    assert_eq!(repo.meta_value(1).unwrap(), None);
    db.commit_batch(batch).unwrap();
    assert_eq!(
        repo.block_header_raw(7).unwrap().as_deref(),
        Some(b"header".as_slice())
    );
    assert_eq!(
        repo.meta_value(1).unwrap(),
        Some(7u64.to_le_bytes().to_vec())
    );
}

#[test]
fn test_external_evm_publication_batch_clears_marker_and_updates_indexes_before_last_number() {
    let db = Arc::new(MockFinalChainStore::new());
    let repo = FinalChainRepository::new(db.clone());
    let mut bloom = FinalChainLogBloom::ZERO;
    bloom.as_mut_bytes()[0] = 0x01;
    bloom.as_mut_bytes()[255] = 0x80;
    repo.write_external_evm_pending_publication(FinalChainExternalEvmPendingPublication {
        payload: b"stale-pending-publication",
    })
    .unwrap();

    repo.write_block(FinalChainBlockPublication {
        log_bloom_index_update: Some(FinalChainLogBloomIndexUpdate {
            block_number: 17,
            bloom: &bloom,
        }),
        transaction_index_updates: &[FinalChainTransactionIndexUpdate {
            transaction_hash: H256::from_low_u64_be(0x7777),
            position: 2,
            is_system: false,
            system_transaction_rlp: None,
            receipt_rlp: b"receipt-by-hash",
        }],
        period_system_transactions_update: Some(FinalChainPeriodSystemTransactionsUpdate {
            period: 17,
            hashes_rlp: b"system-hashes",
        }),
        clear_pending_publication: true,
        ..FinalChainBlockPublication::new(17, H256::from_low_u64_be(0x5555), b"header", b"receipts")
    })
    .unwrap();

    let level_zero_chunk_id = final_chain_log_bloom_chunk_id(0, 1).unwrap();
    let level_zero_raw = repo
        .log_blooms_chunk_raw(level_zero_chunk_id)
        .unwrap()
        .unwrap();
    let level_zero_chunk = decode_final_chain_log_bloom_chunk(Some(&level_zero_raw)).unwrap();
    assert_eq!(level_zero_chunk[1], bloom);

    let level_one_chunk_id = final_chain_log_bloom_chunk_id(1, 0).unwrap();
    let level_one_raw = repo
        .log_blooms_chunk_raw(level_one_chunk_id)
        .unwrap()
        .unwrap();
    let level_one_chunk = decode_final_chain_log_bloom_chunk(Some(&level_one_raw)).unwrap();
    assert_eq!(level_one_chunk[1], bloom);
    assert_eq!(
        repo.meta_value(1).unwrap(),
        Some(17u64.to_le_bytes().to_vec())
    );
    assert_eq!(
        db.get(Column::TrxPeriod, H256::from_low_u64_be(0x7777).as_bytes())
            .unwrap()
            .map(|value| value.to_vec()),
        Some({
            let mut stream = rlp::RlpStream::new_list(2);
            stream.append(&17u64);
            stream.append(&2u32);
            stream.out().to_vec()
        })
    );
    assert_eq!(
        repo.receipt_by_trx_hash(H256::from_low_u64_be(0x7777))
            .unwrap(),
        Some(b"receipt-by-hash".to_vec())
    );
    assert_eq!(
        db.get(Column::PeriodSystemTransactions, &17u64.to_le_bytes())
            .unwrap()
            .map(|value| value.to_vec()),
        Some(b"system-hashes".to_vec())
    );
    assert_eq!(repo.external_evm_pending_publication_raw().unwrap(), None);
}

#[test]
fn system_transaction_index_rejects_missing_or_mismatched_payload() {
    let db = Arc::new(MockFinalChainStore::new());
    let repo = FinalChainRepository::new(db.clone());
    for (payload, expected) in [(&[][..], "empty"), (&[0xc0][..], "hash")] {
        let mut batch = db.create_batch();
        let error = repo
            .write_transaction_index_update(
                1,
                &mut batch,
                FinalChainTransactionIndexUpdate {
                    transaction_hash: H256::zero(),
                    position: 0,
                    is_system: true,
                    system_transaction_rlp: Some(payload),
                    receipt_rlp: &[],
                },
            )
            .unwrap_err();
        assert!(error.to_string().contains(expected));
    }
}

#[test]
fn test_receipt_by_trx_hash() {
    let db = Arc::new(MockFinalChainStore::new());
    let repo = FinalChainRepository::new(db.clone());
    let trx_hash = H256::from_low_u64_be(0x4444);
    db.put(
        Column::FinalChainReceiptByTrxHash,
        trx_hash.as_bytes(),
        b"receipt",
    );

    let result = repo.receipt_by_trx_hash(trx_hash).unwrap();
    assert_eq!(result, Some(b"receipt".to_vec()));
}
