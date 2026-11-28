use super::*;
use crate::db::{DbIterator, DbWriter};
use std::collections::{BTreeMap, HashMap};
use std::sync::RwLock;

enum MockBatchOp {
    Put(Column, Vec<u8>, Vec<u8>),
    Delete(Column, Vec<u8>),
}

type MemoryColumns = HashMap<String, BTreeMap<Vec<u8>, Vec<u8>>>;

struct MockPbftStore {
    data: RwLock<MemoryColumns>,
}

impl MockPbftStore {
    fn new() -> Self {
        MockPbftStore {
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

impl DbReader for MockPbftStore {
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

impl DbWriter for MockPbftStore {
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
        MockPbftStore::put(self, col, key, value);
        Ok(())
    }

    fn delete(&self, col: Column, key: &[u8]) -> Result<()> {
        MockPbftStore::delete(self, col, key);
        Ok(())
    }
}

#[test]
fn test_mock_period_store_exist() {
    let db = MockPbftStore::new();
    let hash = H256::from_low_u64_be(3);

    assert!(!db.exist(Column::PbftBlockPeriod, hash.as_bytes()).unwrap());

    db.put(Column::PbftBlockPeriod, hash.as_bytes(), &[0xAA]);

    assert!(db.exist(Column::PbftBlockPeriod, hash.as_bytes()).unwrap());
    assert!(
        !db.exist(Column::ProposedPbftBlocks, hash.as_bytes())
            .unwrap()
    );
}

#[test]
fn test_pbft_mgr_field() {
    let db = Arc::new(MockPbftStore::new());
    let repo = PbftRepository::new(db.clone());

    assert_eq!(repo.manager_field(0).unwrap(), None);

    db.put(Column::PbftMgrRoundStep, &[0], &7u32.to_le_bytes());
    assert_eq!(repo.manager_field(0).unwrap(), Some(7));
}

#[test]
fn test_pbft_mgr_status() {
    let db = Arc::new(MockPbftStore::new());
    let repo = PbftRepository::new(db.clone());

    assert_eq!(repo.manager_status(1).unwrap(), None);

    db.put(Column::PbftMgrStatus, &[1], &[1]);
    assert_eq!(repo.manager_status(1).unwrap(), Some(true));
}

#[test]
fn test_cert_voted_block_in_round_rlp() {
    let db = Arc::new(MockPbftStore::new());
    let repo = PbftRepository::new(db.clone());
    let value = vec![0xC2, 0x01, 0x02];

    assert!(repo.cert_voted_block_in_round_rlp().unwrap().is_none());

    db.put(Column::CertVotedBlockInRound, &SINGLE_VALUE_KEY, &value);
    assert_eq!(repo.cert_voted_block_in_round_rlp().unwrap(), Some(value));
}

#[test]
fn test_proposed_pbft_blocks_rlp() {
    let db = Arc::new(MockPbftStore::new());
    let repo = PbftRepository::new(db.clone());

    db.put(
        Column::ProposedPbftBlocks,
        H256::from_low_u64_be(1).as_bytes(),
        &[0xAA],
    );
    db.put(
        Column::ProposedPbftBlocks,
        H256::from_low_u64_be(2).as_bytes(),
        &[0xBB],
    );

    let mut res = repo.proposed_rlp().unwrap();
    res.sort();
    assert_eq!(res, vec![vec![0xAA], vec![0xBB]]);
}

#[test]
fn test_proposed_pbft_block_batch_delete_waits_for_commit() {
    let db = Arc::new(MockPbftStore::new());
    let repo = PbftRepository::new(db.clone());
    let hash = H256::from_low_u64_be(3);

    db.put(Column::ProposedPbftBlocks, hash.as_bytes(), &[0xCC]);

    let mut batch = DbWriter::create_batch(db.as_ref());
    repo.remove_proposed_in_batch(&mut batch, hash).unwrap();

    assert_eq!(repo.proposed_rlp().unwrap(), vec![vec![0xCC]]);

    DbWriter::commit_batch(db.as_ref(), batch).unwrap();

    assert!(repo.proposed_rlp().unwrap().is_empty());
}

#[test]
fn test_pbft_head() {
    let db = Arc::new(MockPbftStore::new());
    let repo = PbftRepository::new(db.clone());
    let hash = H256::from_low_u64_be(9);
    let head = b"head-data".to_vec();

    assert_eq!(repo.head(hash).unwrap(), None);
    db.put(Column::PbftHead, hash.as_bytes(), &head);
    assert_eq!(repo.head(hash).unwrap(), Some(head));
}

#[test]
fn test_own_verified_votes_rlp() {
    let db = Arc::new(MockPbftStore::new());
    let repo = PbftRepository::new(db.clone());

    db.put(
        Column::LatestRoundOwnVotes,
        H256::from_low_u64_be(11).as_bytes(),
        &[0xA1],
    );
    db.put(
        Column::LatestRoundOwnVotes,
        H256::from_low_u64_be(12).as_bytes(),
        &[0xA2],
    );

    let mut res = repo.own_verified_votes_rlp().unwrap();
    res.sort();
    assert_eq!(res, vec![vec![0xA1], vec![0xA2]]);
}

#[test]
fn own_verified_vote_records_reject_non_hash_key() {
    let db = Arc::new(MockPbftStore::new());
    let repo = PbftRepository::new(db.clone());
    db.put(Column::LatestRoundOwnVotes, &[0x11; 31], &[0xA1]);

    let error = repo.own_verified_vote_records().unwrap_err().to_string();
    assert!(error.contains("expected 32, got 31"));
}

#[test]
fn extra_reward_vote_records_reject_non_hash_key() {
    let db = Arc::new(MockPbftStore::new());
    let repo = PbftRepository::new(db.clone());
    db.put(Column::ExtraRewardVotes, &[0x22; 31], &[0xB1]);

    let error = repo.extra_reward_vote_records().unwrap_err().to_string();
    assert!(error.contains("expected 32, got 31"));
}

#[test]
fn finalized_reward_vote_cursor_round_trips_through_batch() {
    let db = Arc::new(MockPbftStore::new());
    let repo = PbftRepository::new(db.clone());
    let cursor = StoredFinalizedRewardVoteCursor {
        period: 12,
        round: 2,
        step: 3,
        block_hash: H256::from([0x44; 32]),
        votes_bundle_rlp: vec![0xc1, 0x01],
    };
    let mut batch = DbWriter::create_batch(db.as_ref());
    repo.write_finalized_reward_vote_cursor_in_batch(&mut batch, cursor.clone())
        .unwrap();
    assert!(repo.finalized_reward_vote_cursor().unwrap().is_none());

    DbWriter::commit_batch(db.as_ref(), batch).unwrap();
    assert_eq!(repo.finalized_reward_vote_cursor().unwrap(), Some(cursor));
}

#[test]
fn test_all_two_t_plus_one_votes_rlp() {
    let db = Arc::new(MockPbftStore::new());
    let repo = PbftRepository::new(db.clone());

    let mut soft_votes = rlp::RlpStream::new_list(1);
    soft_votes.append_raw(&[0xC1, 0xA1], 1);
    db.put(
        Column::LatestRoundTwoTPlusOneVotes,
        &[TwoTPlusOneVotedBlockType::SoftVoted as u8],
        soft_votes.out().as_ref(),
    );

    let mut cert_votes = rlp::RlpStream::new_list(2);
    cert_votes.append_raw(&[0xC1, 0xB1], 1);
    cert_votes.append_raw(&[0xC1, 0xB2], 1);
    db.put(
        Column::LatestRoundTwoTPlusOneVotes,
        &[TwoTPlusOneVotedBlockType::CertVoted as u8],
        cert_votes.out().as_ref(),
    );

    let res = repo.all_two_t_plus_one_votes_rlp().unwrap();
    assert_eq!(
        res,
        vec![vec![0xC1, 0xA1], vec![0xC1, 0xB1], vec![0xC1, 0xB2]]
    );
}

#[test]
fn test_reward_votes_rlp() {
    let db = Arc::new(MockPbftStore::new());
    let repo = PbftRepository::new(db.clone());

    db.put(
        Column::ExtraRewardVotes,
        H256::from_low_u64_be(21).as_bytes(),
        &[0xF1],
    );
    db.put(
        Column::ExtraRewardVotes,
        H256::from_low_u64_be(22).as_bytes(),
        &[0xF2],
    );

    let mut res = repo.reward_votes_rlp().unwrap();
    res.sort();
    assert_eq!(res, vec![vec![0xF1], vec![0xF2]]);
}

#[test]
fn test_vote_writes_wait_for_batch_commit() {
    let db = Arc::new(MockPbftStore::new());
    let repo = PbftRepository::new(db.clone());
    let own_hash = H256::from_low_u64_be(31);
    let reward_hash = H256::from_low_u64_be(32);

    let mut batch = DbWriter::create_batch(db.as_ref());
    repo.write_own_verified_vote_in_batch(&mut batch, own_hash, &[0xA1])
        .unwrap();
    repo.write_extra_reward_vote_in_batch(&mut batch, reward_hash, &[0xB1])
        .unwrap();

    assert!(repo.own_verified_votes_rlp().unwrap().is_empty());
    assert!(repo.reward_votes_rlp().unwrap().is_empty());

    DbWriter::commit_batch(db.as_ref(), batch).unwrap();

    assert_eq!(repo.own_verified_votes_rlp().unwrap(), vec![vec![0xA1]]);
    assert_eq!(repo.reward_votes_rlp().unwrap(), vec![vec![0xB1]]);
}

#[test]
fn test_cert_voted_block_write_waits_for_batch_commit() {
    let db = Arc::new(MockPbftStore::new());
    let repo = PbftRepository::new(db.clone());

    let mut batch = DbWriter::create_batch(db.as_ref());
    repo.write_cert_voted_block_in_round_in_batch(&mut batch, 12, &[0xC0])
        .unwrap();

    assert!(repo.cert_voted_block_in_round_rlp().unwrap().is_none());

    DbWriter::commit_batch(db.as_ref(), batch).unwrap();

    let mut expected = rlp::RlpStream::new_list(2);
    expected.append(&12u64);
    expected.append_raw(&[0xC0], 1);
    assert_eq!(
        repo.cert_voted_block_in_round_rlp().unwrap(),
        Some(expected.out().to_vec())
    );
}

#[test]
fn test_manager_transition_writes_wait_for_batch_commit() {
    let db = Arc::new(MockPbftStore::new());
    let repo = PbftRepository::new(db.clone());

    db.put(Column::PbftMgrRoundStep, &[0], &1u32.to_le_bytes());
    db.put(Column::PbftMgrRoundStep, &[1], &1u32.to_le_bytes());
    db.put(Column::PbftMgrStatus, &[2], &[1]);
    db.put(
        Column::CertVotedBlockInRound,
        &SINGLE_VALUE_KEY,
        &[0xC2, 0x01, 0x02],
    );

    let mut batch = DbWriter::create_batch(db.as_ref());
    repo.write_manager_field_in_batch(&mut batch, 0, 7).unwrap();
    repo.write_manager_field_in_batch(&mut batch, 1, 4).unwrap();
    repo.write_manager_status_in_batch(&mut batch, 2, false)
        .unwrap();
    repo.write_head_in_batch(&mut batch, H256::from_low_u64_be(51), &[0xA5])
        .unwrap();
    repo.remove_cert_voted_block_in_round_in_batch(&mut batch)
        .unwrap();

    assert_eq!(repo.manager_field(0).unwrap(), Some(1));
    assert_eq!(repo.manager_field(1).unwrap(), Some(1));
    assert_eq!(repo.manager_status(2).unwrap(), Some(true));
    assert_eq!(repo.head(H256::from_low_u64_be(51)).unwrap(), None);
    assert!(repo.cert_voted_block_in_round_rlp().unwrap().is_some());

    DbWriter::commit_batch(db.as_ref(), batch).unwrap();

    assert_eq!(repo.manager_field(0).unwrap(), Some(7));
    assert_eq!(repo.manager_field(1).unwrap(), Some(4));
    assert_eq!(repo.manager_status(2).unwrap(), Some(false));
    assert_eq!(
        repo.head(H256::from_low_u64_be(51)).unwrap(),
        Some(vec![0xA5])
    );
    assert!(repo.cert_voted_block_in_round_rlp().unwrap().is_none());
}

#[test]
fn test_vote_deletes_wait_for_batch_commit() {
    let db = Arc::new(MockPbftStore::new());
    let repo = PbftRepository::new(db.clone());
    let own_hash = H256::from_low_u64_be(41);
    let reward_hash = H256::from_low_u64_be(42);
    db.put(Column::LatestRoundOwnVotes, own_hash.as_bytes(), &[0xA1]);
    db.put(Column::ExtraRewardVotes, reward_hash.as_bytes(), &[0xB1]);

    let mut batch = DbWriter::create_batch(db.as_ref());
    repo.remove_own_verified_vote_in_batch(&mut batch, own_hash)
        .unwrap();
    repo.remove_extra_reward_vote_in_batch(&mut batch, reward_hash)
        .unwrap();

    assert_eq!(repo.own_verified_votes_rlp().unwrap(), vec![vec![0xA1]]);
    assert_eq!(repo.reward_votes_rlp().unwrap(), vec![vec![0xB1]]);

    DbWriter::commit_batch(db.as_ref(), batch).unwrap();

    assert!(repo.own_verified_votes_rlp().unwrap().is_empty());
    assert!(repo.reward_votes_rlp().unwrap().is_empty());
}

#[test]
fn test_two_t_plus_one_batch_replaces_bundle() {
    let db = Arc::new(MockPbftStore::new());
    let repo = PbftRepository::new(db.clone());
    let vote_type = TwoTPlusOneVotedBlockType::SoftVoted as u8;

    let mut old_bundle = rlp::RlpStream::new_list(1);
    old_bundle.append_raw(&[0xC1, 0xA1], 1);
    db.put(
        Column::LatestRoundTwoTPlusOneVotes,
        &[vote_type],
        old_bundle.out().as_ref(),
    );

    let mut new_bundle = rlp::RlpStream::new_list(1);
    new_bundle.append_raw(&[0xC1, 0xB1], 1);
    let mut batch = DbWriter::create_batch(db.as_ref());
    repo.replace_two_t_plus_one_votes_in_batch(&mut batch, vote_type, new_bundle.out().as_ref())
        .unwrap();

    assert_eq!(
        repo.all_two_t_plus_one_votes_rlp().unwrap(),
        vec![vec![0xC1, 0xA1]]
    );

    DbWriter::commit_batch(db.as_ref(), batch).unwrap();

    assert_eq!(
        repo.all_two_t_plus_one_votes_rlp().unwrap(),
        vec![vec![0xC1, 0xB1]]
    );
}
