use anyhow::Result;
use ethereum_types::H256;
use std::sync::Arc;

use crate::Column;
use crate::SINGLE_VALUE_KEY;
use crate::StorageError;
use crate::db::{DbReader, DbWriter};

#[repr(u8)]
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum TwoTPlusOneVotedBlockType {
    SoftVoted = 0,
    CertVoted = 1,
    NextVoted = 2,
    NextVotedNull = 3,
}

impl TwoTPlusOneVotedBlockType {
    const ALL: [TwoTPlusOneVotedBlockType; 4] = [
        TwoTPlusOneVotedBlockType::SoftVoted,
        TwoTPlusOneVotedBlockType::CertVoted,
        TwoTPlusOneVotedBlockType::NextVoted,
        TwoTPlusOneVotedBlockType::NextVotedNull,
    ];
}

pub struct PbftRepository<D: DbReader> {
    db: Arc<D>,
}

/// One latest-round `2t+1` storage slot with its voted-block category.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredTwoTPlusOneVotesBundle {
    /// Stable legacy category key (`0..=3`).
    pub kind: u8,
    /// Canonical RLP list of weighted PBFT vote payloads.
    pub votes_bundle_rlp: Vec<u8>,
}

/// One persisted locally produced PBFT vote with its canonical storage key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredOwnVerifiedVote {
    /// Canonical signed-vote hash stored as the RocksDB key.
    pub vote_hash: H256,
    /// Persisted weighted PBFT vote RLP stored as the row value.
    pub vote_rlp: Vec<u8>,
}

/// One persisted extra reward PBFT vote with its canonical storage key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredExtraRewardVote {
    /// Canonical signed-vote hash stored as the RocksDB key.
    pub vote_hash: H256,
    /// Persisted weighted PBFT vote RLP stored as the row value.
    pub vote_rlp: Vec<u8>,
}

/// Durable identity of the cert-vote bundle selected by finalization rewards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredFinalizedRewardVoteCursor {
    /// Finalized PBFT period whose cert votes are reward-eligible.
    pub period: u64,
    /// Certified round selected for that period.
    pub round: u64,
    /// Certified step selected for that round.
    pub step: u64,
    /// Certified PBFT block hash.
    pub block_hash: H256,
    /// Canonical weighted cert-vote bundle selected for reward processing.
    pub votes_bundle_rlp: Vec<u8>,
}

impl<D: DbReader> PbftRepository<D> {
    /// Creates a PBFT repository over the shared database handle.
    pub fn new(db: Arc<D>) -> Self {
        PbftRepository { db }
    }

    /// Returns true when a PBFT block hash has a finalized period index entry.
    /// C++ mapping: `DbStorage::pbftBlockInDb(blk_hash_t const&)`.
    pub fn exists(&self, pbft_hash: H256) -> Result<bool> {
        self.db.exist(Column::PbftBlockPeriod, pbft_hash.as_bytes())
    }

    /// Reads a PBFT manager numeric field and validates fixed-width encoding.
    /// C++ mapping: `DbStorage::getPbftMgrField(PbftMgrField)`.
    pub fn manager_field(&self, field: u8) -> Result<Option<u32>> {
        let Some(value) = self.db.get(Column::PbftMgrRoundStep, &[field])? else {
            return Ok(None);
        };
        let value = value.as_ref();
        if value.is_empty() {
            return Ok(None);
        }
        if value.len() != std::mem::size_of::<u32>() {
            return Err(StorageError::Read(format!(
                "Invalid pbft_mgr_round_step value size: expected {}, got {}",
                std::mem::size_of::<u32>(),
                value.len()
            ))
            .into());
        }

        let mut num = [0u8; 4];
        num.copy_from_slice(value);
        Ok(Some(u32::from_le_bytes(num)))
    }

    /// Reads a PBFT manager status flag.
    /// C++ mapping: `DbStorage::getPbftMgrStatus(PbftMgrStatus)`.
    pub fn manager_status(&self, field: u8) -> Result<Option<bool>> {
        let Some(value) = self.db.get(Column::PbftMgrStatus, &[field])? else {
            return Ok(None);
        };
        let value = value.as_ref();
        if value.is_empty() {
            return Ok(None);
        }

        Ok(Some(value[0] != 0))
    }

    /// Returns serialized cert-voted block-with-round payload for the latest round.
    /// C++ mapping: `DbStorage::getCertVotedBlockInRound() const`.
    pub fn cert_voted_block_in_round_rlp(&self) -> Result<Option<Vec<u8>>> {
        Ok(self
            .db
            .get(Column::CertVotedBlockInRound, &SINGLE_VALUE_KEY)?
            .map(|value| value.as_ref().to_vec())
            .filter(|value| !value.is_empty()))
    }

    /// Returns all cached proposed PBFT blocks as raw RLP payloads.
    /// C++ mapping: `DbStorage::getProposedPbftBlocks()`.
    pub fn proposed_rlp(&self) -> Result<Vec<Vec<u8>>> {
        let mut result = Vec::new();
        for item in self.db.iter(Column::ProposedPbftBlocks) {
            let (_, value) = item?;
            result.push(value.into_vec());
        }
        Ok(result)
    }

    /// Returns serialized PBFT head bytes associated with a head hash.
    /// C++ mapping: `DbStorage::getPbftHead(blk_hash_t const&)`.
    pub fn head(&self, pbft_hash: H256) -> Result<Option<Vec<u8>>> {
        Ok(self
            .db
            .get(Column::PbftHead, pbft_hash.as_bytes())?
            .map(|value| value.as_ref().to_vec())
            .filter(|value| !value.is_empty()))
    }

    /// Returns all locally stored verified votes for the latest round.
    /// C++ mapping: `DbStorage::getOwnVerifiedVotes()`.
    pub fn own_verified_votes_rlp(&self) -> Result<Vec<Vec<u8>>> {
        let mut result = Vec::new();
        for item in self.db.iter(Column::LatestRoundOwnVotes) {
            let (_, value) = item?;
            result.push(value.into_vec());
        }
        Ok(result)
    }

    /// Returns locally produced votes with their storage keys in hash order.
    ///
    /// Each key must be exactly 32 bytes. Payload semantics are deliberately
    /// validated by the consensus layer, which owns the PBFT codec and checks
    /// that the decoded canonical hash matches `vote_hash`.
    pub fn own_verified_vote_records(&self) -> Result<Vec<StoredOwnVerifiedVote>> {
        let mut result = Vec::new();
        for item in self.db.iter(Column::LatestRoundOwnVotes) {
            let (key, value) = item?;
            if key.len() != 32 {
                return Err(StorageError::Read(format!(
                    "Invalid latest_round_own_votes key size: expected 32, got {}",
                    key.len()
                ))
                .into());
            }
            result.push(StoredOwnVerifiedVote {
                vote_hash: H256::from_slice(&key),
                vote_rlp: value.into_vec(),
            });
        }
        result.sort_unstable_by_key(|record| record.vote_hash);
        Ok(result)
    }

    /// Returns canonical hashes used as keys for all locally produced votes.
    pub fn own_verified_vote_hashes(&self) -> Result<Vec<H256>> {
        Ok(self
            .own_verified_vote_records()?
            .into_iter()
            .map(|record| record.vote_hash)
            .collect())
    }

    /// Returns flattened votes from all stored 2t+1 vote bundles.
    /// C++ mapping: `DbStorage::getAllTwoTPlusOneVotes()`.
    pub fn all_two_t_plus_one_votes_rlp(&self) -> Result<Vec<Vec<u8>>> {
        let mut result = Vec::new();
        for vote_type in TwoTPlusOneVotedBlockType::ALL.iter() {
            let Some(votes_bundle_rlp) = self
                .db
                .get(Column::LatestRoundTwoTPlusOneVotes, &[*vote_type as u8])?
            else {
                continue;
            };
            let votes_bundle_rlp = votes_bundle_rlp.as_ref();
            if votes_bundle_rlp.is_empty() {
                continue;
            }

            let votes = rlp::Rlp::new(votes_bundle_rlp);
            for vote in votes.iter() {
                result.push(vote.as_raw().to_vec());
            }
        }
        Ok(result)
    }

    /// Returns non-empty latest-round `2t+1` slots without discarding category.
    ///
    /// Results follow stable category order. Keeping the key attached lets
    /// consensus restoration validate each bundle's vote type and reconstruct
    /// the authoritative voted-block mapping rather than merely flattening
    /// votes into compatibility sidecars.
    pub fn two_t_plus_one_votes_bundles(&self) -> Result<Vec<StoredTwoTPlusOneVotesBundle>> {
        let mut result = Vec::new();
        for vote_type in TwoTPlusOneVotedBlockType::ALL {
            let kind = vote_type as u8;
            let Some(value) = self.db.get(Column::LatestRoundTwoTPlusOneVotes, &[kind])? else {
                continue;
            };
            let votes_bundle_rlp = value.as_ref().to_vec();
            if !votes_bundle_rlp.is_empty() {
                result.push(StoredTwoTPlusOneVotesBundle {
                    kind,
                    votes_bundle_rlp,
                });
            }
        }
        Ok(result)
    }

    /// Returns all stored extra reward votes for the latest finalized block.
    /// C++ mapping: `DbStorage::getRewardVotes()`.
    pub fn reward_votes_rlp(&self) -> Result<Vec<Vec<u8>>> {
        let mut result = Vec::new();
        for item in self.db.iter(Column::ExtraRewardVotes) {
            let (_, value) = item?;
            result.push(value.into_vec());
        }
        Ok(result)
    }

    /// Returns extra reward votes with their keys in canonical hash order.
    ///
    /// Keys must be exactly 32 bytes. Consensus validates weighted PBFT payload
    /// semantics and decoded hash/key equality before using these records.
    pub fn extra_reward_vote_records(&self) -> Result<Vec<StoredExtraRewardVote>> {
        let mut result = Vec::new();
        for item in self.db.iter(Column::ExtraRewardVotes) {
            let (key, value) = item?;
            if key.len() != 32 {
                return Err(StorageError::Read(format!(
                    "Invalid extra_reward_votes key size: expected 32, got {}",
                    key.len()
                ))
                .into());
            }
            result.push(StoredExtraRewardVote {
                vote_hash: H256::from_slice(&key),
                vote_rlp: value.into_vec(),
            });
        }
        result.sort_unstable_by_key(|record| record.vote_hash);
        Ok(result)
    }

    /// Returns canonical keys for all extra reward votes in hash order.
    pub fn extra_reward_vote_hashes(&self) -> Result<Vec<H256>> {
        Ok(self
            .extra_reward_vote_records()?
            .into_iter()
            .map(|record| record.vote_hash)
            .collect())
    }

    /// Loads the finalized reward-vote cursor from its dedicated durable row.
    ///
    /// Returns `None` before the first reward reset. The fixed-width encoding
    /// begins with three little-endian `u64` values and a 32-byte hash, followed
    /// by the non-empty canonical cert-vote bundle. Malformed rows fail instead
    /// of falling back to the mutable latest cert bundle.
    pub fn finalized_reward_vote_cursor(&self) -> Result<Option<StoredFinalizedRewardVoteCursor>> {
        let Some(value) = self
            .db
            .get(Column::FinalizedRewardVoteCursor, &SINGLE_VALUE_KEY)?
        else {
            return Ok(None);
        };
        let value = value.as_ref();
        if value.is_empty() {
            return Ok(None);
        }
        if value.len() <= 56 {
            return Err(StorageError::Read(format!(
                "Invalid finalized_reward_vote_cursor value size: expected more than 56, got {}",
                value.len()
            ))
            .into());
        }
        let decode_u64 = |offset: usize| {
            let mut bytes = [0_u8; 8];
            bytes.copy_from_slice(&value[offset..offset + 8]);
            u64::from_le_bytes(bytes)
        };
        Ok(Some(StoredFinalizedRewardVoteCursor {
            period: decode_u64(0),
            round: decode_u64(8),
            step: decode_u64(16),
            block_hash: H256::from_slice(&value[24..56]),
            votes_bundle_rlp: value[56..].to_vec(),
        }))
    }
}

impl<D: DbReader + DbWriter> PbftRepository<D> {
    /// Stores one extra reward vote payload.
    /// C++ mapping: `DbStorage::saveExtraRewardVote(const std::shared_ptr<PbftVote>&)`.
    pub fn write_extra_reward_vote(&self, vote_hash: H256, vote_rlp: &[u8]) -> Result<()> {
        self.db
            .put(Column::ExtraRewardVotes, vote_hash.as_bytes(), vote_rlp)
    }

    /// Appends one extra reward vote payload to a caller-owned storage batch.
    ///
    /// Inputs:
    /// - `batch`: Rust storage write batch that owns the eventual atomic commit.
    /// - `vote_hash`: canonical PBFT vote hash used as the extra reward-vote key.
    /// - `vote_rlp`: weighted PBFT vote bytes, matching `PbftVote::rlp(true, true)`.
    ///
    /// Outputs:
    /// - Appends a put in `extra_reward_votes`.
    ///
    /// Invariants and edge behavior:
    /// - Existing keys are overwritten, matching RocksDB put semantics used by
    ///   the legacy C++ path.
    pub fn write_extra_reward_vote_in_batch(
        &self,
        batch: &mut D::Batch,
        vote_hash: H256,
        vote_rlp: &[u8],
    ) -> Result<()> {
        self.db.batch_put(
            batch,
            Column::ExtraRewardVotes,
            vote_hash.as_bytes(),
            vote_rlp,
        )
    }

    /// Stores the latest cert-voted block together with the round number.
    /// C++ mapping: `DbStorage::saveCertVotedBlockInRound(PbftRound, const std::shared_ptr<PbftBlock>&)`.
    pub fn write_cert_voted_block_in_round(&self, round: u64, block_rlp: &[u8]) -> Result<()> {
        let mut stream = rlp::RlpStream::new_list(2);
        stream.append(&round);
        stream.append_raw(block_rlp, 1);
        self.db.put(
            Column::CertVotedBlockInRound,
            &SINGLE_VALUE_KEY,
            &stream.out(),
        )
    }

    /// Appends the latest cert-voted block and its round to a caller-owned
    /// storage batch.
    ///
    /// Inputs:
    /// - `batch`: Rust storage write batch that owns the eventual atomic
    ///   commit.
    /// - `round`: PBFT round associated with the cert-voted block.
    /// - `block_rlp`: Canonical PBFT block bytes matching
    ///   `PbftBlock::rlp(true)`.
    ///
    /// Outputs:
    /// - Appends a put in `cert_voted_block_in_round` at the legacy
    ///   single-value key.
    ///
    /// Invariants and edge behavior:
    /// - The stored value is the legacy two-item RLP list `[round, block]`.
    /// - `block_rlp` is embedded as raw RLP bytes and is not decoded or
    ///   normalized by storage.
    pub fn write_cert_voted_block_in_round_in_batch(
        &self,
        batch: &mut D::Batch,
        round: u64,
        block_rlp: &[u8],
    ) -> Result<()> {
        let mut stream = rlp::RlpStream::new_list(2);
        stream.append(&round);
        stream.append_raw(block_rlp, 1);
        self.db.batch_put(
            batch,
            Column::CertVotedBlockInRound,
            &SINGLE_VALUE_KEY,
            &stream.out(),
        )
    }

    /// Stores a proposed PBFT block payload by its hash.
    /// C++ mapping: `DbStorage::saveProposedPbftBlock(const std::shared_ptr<PbftBlock>&)`.
    pub fn write_proposed(&self, block_hash: H256, block_rlp: &[u8]) -> Result<()> {
        self.db
            .put(Column::ProposedPbftBlocks, block_hash.as_bytes(), block_rlp)
    }

    /// Removes the cached cert-voted block for the latest round.
    /// C++ mapping: `DbStorage::removeCertVotedBlockInRound(Batch&)`.
    pub fn remove_cert_voted_block_in_round(&self) -> Result<()> {
        self.db
            .delete(Column::CertVotedBlockInRound, &SINGLE_VALUE_KEY)
    }

    /// Appends removal of the cached cert-voted block to a caller-owned batch.
    ///
    /// Inputs:
    /// - `batch`: Rust storage write batch that owns the eventual atomic commit.
    ///
    /// Outputs:
    /// - Appends a delete in `cert_voted_block_in_round` at the legacy
    ///   single-value key.
    ///
    /// Invariants and edge behavior:
    /// - Missing keys are RocksDB delete no-ops, matching legacy storage
    ///   behavior.
    pub fn remove_cert_voted_block_in_round_in_batch(&self, batch: &mut D::Batch) -> Result<()> {
        self.db
            .batch_delete(batch, Column::CertVotedBlockInRound, &SINGLE_VALUE_KEY)
    }

    /// Removes one proposed PBFT block by hash.
    /// C++ mapping: `DbStorage::removeProposedPbftBlock(const blk_hash_t&, Batch&)`.
    pub fn remove_proposed(&self, block_hash: H256) -> Result<()> {
        self.db
            .delete(Column::ProposedPbftBlocks, block_hash.as_bytes())
    }

    /// Appends removal of one proposed PBFT block to a caller-owned storage batch.
    ///
    /// Inputs:
    /// - `batch`: Rust storage write batch that owns the eventual atomic commit.
    /// - `block_hash`: canonical proposed PBFT block hash used as the cache key.
    ///
    /// Outputs:
    /// - Appends a delete in `proposed_pbft_blocks`.
    ///
    /// Invariants and edge behavior:
    /// - Missing keys are RocksDB delete no-ops, matching legacy storage
    ///   behavior.
    pub fn remove_proposed_in_batch(&self, batch: &mut D::Batch, block_hash: H256) -> Result<()> {
        self.db
            .batch_delete(batch, Column::ProposedPbftBlocks, block_hash.as_bytes())
    }

    /// Removes one cached own verified vote by vote hash.
    /// C++ mapping: `DbStorage::clearOwnVerifiedVotes(Batch&, const std::vector<std::shared_ptr<PbftVote>>&)`.
    pub fn remove_own_verified_vote(&self, vote_hash: H256) -> Result<()> {
        self.db
            .delete(Column::LatestRoundOwnVotes, vote_hash.as_bytes())
    }

    /// Appends removal of one cached own verified vote to a caller-owned storage batch.
    ///
    /// Inputs:
    /// - `batch`: Rust storage write batch that owns the eventual atomic commit.
    /// - `vote_hash`: canonical PBFT vote hash used as the latest own-vote key.
    ///
    /// Outputs:
    /// - Appends a delete in `latest_round_own_votes`.
    ///
    /// Invariants and edge behavior:
    /// - Missing keys are treated as RocksDB delete no-ops, matching legacy
    ///   storage behavior.
    pub fn remove_own_verified_vote_in_batch(
        &self,
        batch: &mut D::Batch,
        vote_hash: H256,
    ) -> Result<()> {
        self.db
            .batch_delete(batch, Column::LatestRoundOwnVotes, vote_hash.as_bytes())
    }

    /// Removes one cached extra reward vote by vote hash.
    /// C++ mapping: `DbStorage::removeExtraRewardVotes(const std::vector<vote_hash_t>&, Batch&)`.
    pub fn remove_extra_reward_vote(&self, vote_hash: H256) -> Result<()> {
        self.db
            .delete(Column::ExtraRewardVotes, vote_hash.as_bytes())
    }

    /// Appends removal of one cached extra reward vote to a caller-owned storage batch.
    ///
    /// Inputs:
    /// - `batch`: Rust storage write batch that owns the eventual atomic commit.
    /// - `vote_hash`: canonical PBFT vote hash used as the extra reward-vote key.
    ///
    /// Outputs:
    /// - Appends a delete in `extra_reward_votes`.
    ///
    /// Invariants and edge behavior:
    /// - Missing keys are treated as RocksDB delete no-ops, matching legacy
    ///   storage behavior.
    pub fn remove_extra_reward_vote_in_batch(
        &self,
        batch: &mut D::Batch,
        vote_hash: H256,
    ) -> Result<()> {
        self.db
            .batch_delete(batch, Column::ExtraRewardVotes, vote_hash.as_bytes())
    }

    pub(super) fn validate_two_t_plus_one_vote_type(vote_type: u8) -> Result<()> {
        if TwoTPlusOneVotedBlockType::ALL
            .iter()
            .any(|item| *item as u8 == vote_type)
        {
            return Ok(());
        }
        Err(StorageError::Read(format!("Invalid two_t_plus_one vote type: {vote_type}")).into())
    }
}

mod manager_round;

#[cfg(test)]
mod tests;
