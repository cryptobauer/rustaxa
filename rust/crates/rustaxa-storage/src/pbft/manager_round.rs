//! PBFT manager state, chain head, and round vote writes.

use super::*;

impl<D: DbReader + DbWriter> PbftRepository<D> {
    pub(crate) fn replace_cert_votes_in_batch(
        &self,
        batch: &mut D::Batch,
        votes_bundle_rlp: &[u8],
    ) -> Result<()> {
        self.replace_two_t_plus_one_votes_in_batch(
            batch,
            TwoTPlusOneVotedBlockType::CertVoted as u8,
            votes_bundle_rlp,
        )
    }

    /// Appends the finalized reward-vote cursor to a caller-owned batch.
    ///
    /// The cursor is encoded canonically as fixed-width scalar fields and must
    /// be committed atomically with the reward-reset cert bundle and stale
    /// extra-vote deletions. Repeated writes replace the single durable row.
    pub fn write_finalized_reward_vote_cursor_in_batch(
        &self,
        batch: &mut D::Batch,
        cursor: StoredFinalizedRewardVoteCursor,
    ) -> Result<()> {
        if cursor.votes_bundle_rlp.is_empty() {
            return Err(StorageError::Read(
                "finalized reward vote cursor bundle must not be empty".into(),
            )
            .into());
        }
        let mut value = Vec::with_capacity(56 + cursor.votes_bundle_rlp.len());
        value.extend_from_slice(&cursor.period.to_le_bytes());
        value.extend_from_slice(&cursor.round.to_le_bytes());
        value.extend_from_slice(&cursor.step.to_le_bytes());
        value.extend_from_slice(cursor.block_hash.as_bytes());
        value.extend_from_slice(&cursor.votes_bundle_rlp);
        self.db.batch_put(
            batch,
            Column::FinalizedRewardVoteCursor,
            &SINGLE_VALUE_KEY,
            &value,
        )
    }

    /// Persists a PBFT manager numeric field value.
    /// C++ mapping: `DbStorage::savePbftMgrField(PbftMgrField, uint32_t)`.
    pub fn write_manager_field(&self, field: u8, value: u32) -> Result<()> {
        self.db
            .put(Column::PbftMgrRoundStep, &[field], &value.to_le_bytes())
    }

    /// Appends a PBFT manager numeric field write to a caller-owned batch.
    ///
    /// Inputs:
    /// - `batch`: Rust storage write batch that owns the eventual atomic commit.
    /// - `field`: C++-compatible `PbftMgrField` discriminant.
    /// - `value`: absolute field value encoded as little-endian `uint32_t`.
    ///
    /// Outputs:
    /// - Appends a put in `pbft_mgr_round_step`.
    ///
    /// Invariants and edge behavior:
    /// - Missing values are not interpreted here; restart/default behavior is a
    ///   read-side contract.
    /// - Existing keys are overwritten, matching legacy RocksDB put semantics.
    pub fn write_manager_field_in_batch(
        &self,
        batch: &mut D::Batch,
        field: u8,
        value: u32,
    ) -> Result<()> {
        self.db.batch_put(
            batch,
            Column::PbftMgrRoundStep,
            &[field],
            &value.to_le_bytes(),
        )
    }

    /// Persists a PBFT manager status flag.
    /// C++ mapping: `DbStorage::savePbftMgrStatus(PbftMgrStatus, bool const&)`.
    pub fn write_manager_status(&self, field: u8, value: bool) -> Result<()> {
        self.db
            .put(Column::PbftMgrStatus, &[field], &[u8::from(value)])
    }

    /// Appends a PBFT manager status flag write to a caller-owned batch.
    ///
    /// Inputs:
    /// - `batch`: Rust storage write batch that owns the eventual atomic commit.
    /// - `field`: C++-compatible `PbftMgrStatus` discriminant.
    /// - `value`: status value encoded with Rust/C++ bool compatibility
    ///   (`0` for false, `1` for true).
    ///
    /// Outputs:
    /// - Appends a put in `pbft_mgr_status`.
    ///
    /// Invariants and edge behavior:
    /// - Existing keys are overwritten, matching legacy RocksDB put semantics.
    pub fn write_manager_status_in_batch(
        &self,
        batch: &mut D::Batch,
        field: u8,
        value: bool,
    ) -> Result<()> {
        self.db
            .batch_put(batch, Column::PbftMgrStatus, &[field], &[u8::from(value)])
    }

    /// Stores serialized PBFT head bytes for a head hash.
    /// C++ mapping: `DbStorage::savePbftHead(blk_hash_t const&, std::string const&)`.
    pub fn write_head(&self, pbft_hash: H256, head_bytes: &[u8]) -> Result<()> {
        self.db
            .put(Column::PbftHead, pbft_hash.as_bytes(), head_bytes)
    }

    /// Appends serialized PBFT head bytes to a caller-owned storage batch.
    ///
    /// Inputs:
    /// - `batch`: Rust storage write batch that owns the eventual atomic commit.
    /// - `pbft_hash`: canonical PBFT block hash used as the head key.
    /// - `head_bytes`: legacy PBFT chain head bytes stored without decoding.
    ///
    /// Outputs:
    /// - Appends a put in `pbft_head`.
    ///
    /// Invariants and edge behavior:
    /// - Existing head bytes for the same hash are overwritten, matching legacy
    ///   RocksDB put semantics.
    /// - The payload is intentionally opaque here; PBFT chain compatibility
    ///   owns the encoded head shape until that object is fully Rust-owned.
    pub fn write_head_in_batch(
        &self,
        batch: &mut D::Batch,
        pbft_hash: H256,
        head_bytes: &[u8],
    ) -> Result<()> {
        self.db
            .batch_put(batch, Column::PbftHead, pbft_hash.as_bytes(), head_bytes)
    }

    /// Stores one locally produced verified vote payload.
    /// C++ mapping: `DbStorage::saveOwnVerifiedVote(const std::shared_ptr<PbftVote>&)`.
    pub fn write_own_verified_vote(&self, vote_hash: H256, vote_rlp: &[u8]) -> Result<()> {
        self.db
            .put(Column::LatestRoundOwnVotes, vote_hash.as_bytes(), vote_rlp)
    }

    /// Appends one locally produced verified vote payload to a caller-owned storage batch.
    ///
    /// Inputs:
    /// - `batch`: Rust storage write batch that owns the eventual atomic commit.
    /// - `vote_hash`: canonical PBFT vote hash used as the latest own-vote key.
    /// - `vote_rlp`: weighted PBFT vote bytes, matching `PbftVote::rlp(true, true)`.
    ///
    /// Outputs:
    /// - Appends a put in `latest_round_own_votes`.
    ///
    /// Invariants and edge behavior:
    /// - Existing keys are overwritten, matching RocksDB put semantics used by
    ///   the legacy C++ path.
    pub fn write_own_verified_vote_in_batch(
        &self,
        batch: &mut D::Batch,
        vote_hash: H256,
        vote_rlp: &[u8],
    ) -> Result<()> {
        self.db.batch_put(
            batch,
            Column::LatestRoundOwnVotes,
            vote_hash.as_bytes(),
            vote_rlp,
        )
    }

    /// Replaces a full 2t+1 vote bundle for the given vote type.
    /// C++ mapping: `DbStorage::replaceTwoTPlusOneVotes(TwoTPlusOneVotedBlockType, const std::vector<std::shared_ptr<PbftVote>>&)`.
    pub fn replace_two_t_plus_one_votes(
        &self,
        vote_type: u8,
        votes_bundle_rlp: &[u8],
    ) -> Result<()> {
        Self::validate_two_t_plus_one_vote_type(vote_type)?;
        self.db
            .delete(Column::LatestRoundTwoTPlusOneVotes, &[vote_type])?;
        self.db.put(
            Column::LatestRoundTwoTPlusOneVotes,
            &[vote_type],
            votes_bundle_rlp,
        )
    }

    /// Appends a full 2t+1 vote bundle replacement to a caller-owned storage batch.
    ///
    /// Inputs:
    /// - `batch`: Rust storage write batch that owns the eventual atomic commit.
    /// - `vote_type`: C++-compatible `TwoTPlusOneVotedBlockType` discriminant.
    /// - `votes_bundle_rlp`: RLP list containing weighted PBFT vote payloads.
    ///
    /// Outputs:
    /// - Appends delete-then-put operations for the latest-round 2t+1 vote slot.
    ///
    /// Invariants and edge behavior:
    /// - The vote type must be one of the C++ discriminants `0..=3`.
    /// - The bundle is keyed only by vote type to preserve legacy
    ///   "latest-round" semantics.
    pub fn replace_two_t_plus_one_votes_in_batch(
        &self,
        batch: &mut D::Batch,
        vote_type: u8,
        votes_bundle_rlp: &[u8],
    ) -> Result<()> {
        Self::validate_two_t_plus_one_vote_type(vote_type)?;
        self.db
            .batch_delete(batch, Column::LatestRoundTwoTPlusOneVotes, &[vote_type])?;
        self.db.batch_put(
            batch,
            Column::LatestRoundTwoTPlusOneVotes,
            &[vote_type],
            votes_bundle_rlp,
        )
    }
}
