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
        self.db
            .batch_put(batch, self.cursor_row.0, self.cursor_row.1, &value)
    }

    /// Persists a PBFT manager numeric field value.
    pub fn write_manager_field(&self, field: u8, value: u32) -> Result<()> {
        self.db
            .put(Column::PbftMgrRoundStep, &[field], &value.to_le_bytes())
    }

    /// Stages the absolute manager field value as a little-endian `u32`.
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
    pub fn write_manager_status(&self, field: u8, value: bool) -> Result<()> {
        self.db
            .put(Column::PbftMgrStatus, &[field], &[u8::from(value)])
    }

    /// Stages a manager flag as one byte, zero for false and one for true.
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
    pub fn write_head(&self, pbft_hash: H256, head_bytes: &[u8]) -> Result<()> {
        self.db
            .put(Column::PbftHead, pbft_hash.as_bytes(), head_bytes)
    }

    /// Stages the encoded PBFT head under the block hash without decoding it.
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
    pub fn write_own_verified_vote(&self, vote_hash: H256, vote_rlp: &[u8]) -> Result<()> {
        self.db
            .put(Column::LatestRoundOwnVotes, vote_hash.as_bytes(), vote_rlp)
    }

    /// Stages a locally signed vote under its canonical vote hash.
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
    pub fn replace_two_t_plus_one_votes(
        &self,
        vote_type: u8,
        votes_bundle_rlp: &[u8],
    ) -> Result<()> {
        Self::validate_two_t_plus_one_vote_type(vote_type)?;
        self.db.put(
            Column::LatestRoundTwoTPlusOneVotes,
            &[vote_type],
            votes_bundle_rlp,
        )
    }

    /// Replaces the latest `2t+1` bundle for this vote type on commit. Only
    /// values in `0..=3` are valid. The key omits the round number.
    pub fn replace_two_t_plus_one_votes_in_batch(
        &self,
        batch: &mut D::Batch,
        vote_type: u8,
        votes_bundle_rlp: &[u8],
    ) -> Result<()> {
        Self::validate_two_t_plus_one_vote_type(vote_type)?;
        self.db.batch_put(
            batch,
            Column::LatestRoundTwoTPlusOneVotes,
            &[vote_type],
            votes_bundle_rlp,
        )
    }
}
