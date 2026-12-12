//! Commits each vote operation in one storage batch. The admission and progress planners
//! select the rows to change.

use anyhow::Result;
use ethereum_types::H256;
use rustaxa_storage::Storage;

/// Stable status for PBFT vote persistence operations.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftVotePersistenceStatus {
    /// The operation committed successfully.
    Applied,
    /// The operation was rejected before commit.
    Rejected,
}

impl PbftVotePersistenceStatus {
    #[must_use]
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Applied => 0,
            Self::Rejected => 1,
        }
    }
}

/// Weighted PBFT vote payload keyed by canonical vote hash.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftVoteStorageRecord {
    /// Canonical PBFT vote hash used as the storage key.
    pub hash: H256,
    /// Weighted PBFT vote RLP bytes.
    pub vote_rlp: Vec<u8>,
}

/// Latest-round `2t+1` vote bundle selected by vote progress.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftTwoTPlusOneVoteBundle {
    /// Numeric code for the threshold mapping kind.
    pub kind: u8,
    /// PBFT period represented by the bundle.
    pub period: u64,
    /// PBFT round represented by the bundle.
    pub round: u64,
    /// PBFT step that triggered persistence.
    pub step: u64,
    /// Block hash selected by the threshold family.
    pub block_hash: H256,
    /// RLP list of weighted PBFT vote payloads.
    pub votes_bundle_rlp: Vec<u8>,
}

/// Optional reward and threshold writes for one accepted vote.
#[derive(Debug, Clone, Eq, PartialEq, Default)]
pub struct PbftVoteProgressPersistenceWrite {
    /// Optional accepted stale cert vote to store as an extra reward vote.
    pub extra_reward_vote: Option<PbftVoteStorageRecord>,
    /// Optional latest-round `2t+1` bundle replacement.
    pub two_t_plus_one_bundle: Option<PbftTwoTPlusOneVoteBundle>,
}

/// Commit the local vote and the progress rows from its admission together.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftLocalVotePersistenceWrite {
    /// Weighted latest-round own-vote row for the admitted local vote.
    pub own_vote: PbftVoteStorageRecord,
    /// Optional extra-reward and `2t+1` rows produced by vote progress.
    pub progress: PbftVoteProgressPersistenceWrite,
}

/// Result returned after one PBFT vote persistence operation.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftVotePersistenceResult {
    /// Stable operation status.
    pub status: PbftVotePersistenceStatus,
    /// Number of logical vote-family writes accepted into the committed batch.
    pub applied_writes: u64,
    /// Stable error code for rejected operations.
    pub error_code: String,
}

fn applied(applied_writes: u64) -> PbftVotePersistenceResult {
    PbftVotePersistenceResult {
        status: PbftVotePersistenceStatus::Applied,
        applied_writes,
        error_code: String::new(),
    }
}

fn rejected(error_code: &str) -> PbftVotePersistenceResult {
    PbftVotePersistenceResult {
        status: PbftVotePersistenceStatus::Rejected,
        applied_writes: 0,
        error_code: error_code.to_string(),
    }
}

fn validate_two_t_plus_one_kind(kind: u8) -> bool {
    kind <= 3
}

fn validate_votes_bundle_rlp(bytes: &[u8]) -> bool {
    let rlp = rlp::Rlp::new(bytes);
    rlp.is_list() && rlp.item_count().is_ok()
}

/// Commits the extra reward vote and threshold bundle in one batch. Reward writes hold the
/// shared storage lock through commit to exclude concurrent reward resets and cursor
/// initialization.
pub fn persist_pbft_vote_progress(
    storage: &Storage,
    write: PbftVoteProgressPersistenceWrite,
) -> Result<PbftVotePersistenceResult> {
    persist_vote_batch(storage, None, write)
}

/// Persists one accepted local vote and all admission progress atomically.
///
/// Inputs are canonical weighted records already validated by the native vote
/// runtime. The operation locks both durable vote families in a stable order,
/// appends every write to one Rust batch, and commits once. Any validation,
/// append, or commit failure rejects the complete operation, so neither the
/// own-vote row nor a progress row can become visible independently.
pub fn persist_local_vote_admission(
    storage: &Storage,
    write: PbftLocalVotePersistenceWrite,
) -> Result<PbftVotePersistenceResult> {
    persist_vote_batch(storage, Some(write.own_vote), write.progress)
}

fn persist_vote_batch(
    storage: &Storage,
    own_vote: Option<PbftVoteStorageRecord>,
    write: PbftVoteProgressPersistenceWrite,
) -> Result<PbftVotePersistenceResult> {
    let _own_vote_guard = own_vote
        .as_ref()
        .map(|_| storage.lock_own_verified_votes())
        .transpose()?;
    let _extra_reward_guard = if write.extra_reward_vote.is_some()
        || write
            .two_t_plus_one_bundle
            .as_ref()
            .is_some_and(|bundle| bundle.kind == 1)
    {
        Some(storage.lock_extra_reward_votes()?)
    } else {
        None
    };
    let mut batch = storage.create_write_batch();
    let mut applied_writes = 0;

    if let Some(own_vote) = own_vote {
        if storage
            .pbft()
            .write_own_verified_vote_in_batch(&mut batch, own_vote.hash, &own_vote.vote_rlp)
            .is_err()
        {
            return Ok(rejected("PBFT_VOTE_PERSIST_STORAGE_FAILURE"));
        }
        applied_writes += 1;
    }

    if let Some(vote) = write.extra_reward_vote {
        if storage
            .pbft()
            .write_extra_reward_vote_in_batch(&mut batch, vote.hash, &vote.vote_rlp)
            .is_err()
        {
            return Ok(rejected("PBFT_VOTE_PERSIST_STORAGE_FAILURE"));
        }
        applied_writes += 1;
    }

    if let Some(bundle) = write.two_t_plus_one_bundle {
        if !validate_two_t_plus_one_kind(bundle.kind) {
            return Ok(rejected("PBFT_VOTE_PERSIST_INVALID_TWO_T_PLUS_ONE_KIND"));
        }
        if !validate_votes_bundle_rlp(&bundle.votes_bundle_rlp) {
            return Ok(rejected(
                "PBFT_VOTE_PERSIST_MALFORMED_TWO_T_PLUS_ONE_BUNDLE",
            ));
        }
        if storage
            .pbft()
            .replace_two_t_plus_one_votes_in_batch(
                &mut batch,
                bundle.kind,
                &bundle.votes_bundle_rlp,
            )
            .is_err()
        {
            return Ok(rejected("PBFT_VOTE_PERSIST_STORAGE_FAILURE"));
        }
        applied_writes += 1;
    }

    if storage.commit_write_batch_with_sync(batch, false).is_err() {
        return Ok(rejected("PBFT_VOTE_PERSIST_STORAGE_FAILURE"));
    }

    Ok(applied(applied_writes))
}

/// Enumerates and deletes the local votes under the same storage lock used for saves. This
/// prevents a new vote from appearing between enumeration and commit.
pub fn clear_own_verified_votes(storage: &Storage) -> Result<PbftVotePersistenceResult> {
    let _guard = storage.lock_own_verified_votes()?;
    let vote_hashes = storage.pbft().own_verified_vote_hashes()?;
    let mut batch = storage.create_write_batch();
    let applied_writes = vote_hashes.len() as u64;

    for hash in vote_hashes {
        if storage
            .pbft()
            .remove_own_verified_vote_in_batch(&mut batch, hash)
            .is_err()
        {
            return Ok(rejected("PBFT_VOTE_PERSIST_STORAGE_FAILURE"));
        }
    }

    if storage.commit_write_batch_with_sync(batch, false).is_err() {
        return Ok(rejected("PBFT_VOTE_PERSIST_STORAGE_FAILURE"));
    }

    Ok(applied(applied_writes))
}

/// Replaces the local weighted vote at its canonical hash. The storage lock serializes the
/// write with cleanup and queries.
pub fn save_own_verified_vote(
    storage: &Storage,
    vote: PbftVoteStorageRecord,
) -> Result<PbftVotePersistenceResult> {
    let _guard = storage.lock_own_verified_votes()?;
    let mut batch = storage.create_write_batch();
    if storage
        .pbft()
        .write_own_verified_vote_in_batch(&mut batch, vote.hash, &vote.vote_rlp)
        .is_err()
    {
        return Ok(rejected("PBFT_VOTE_PERSIST_STORAGE_FAILURE"));
    }
    if storage.commit_write_batch_with_sync(batch, false).is_err() {
        return Ok(rejected("PBFT_VOTE_PERSIST_STORAGE_FAILURE"));
    }
    Ok(applied(1))
}

/// Deletes extra reward votes in one batch. Missing keys have no effect.
pub fn remove_extra_reward_votes(
    storage: &Storage,
    vote_hashes: Vec<H256>,
) -> Result<PbftVotePersistenceResult> {
    let _extra_reward_guard = storage.lock_extra_reward_votes()?;
    let mut batch = storage.create_write_batch();
    let applied_writes = vote_hashes.len() as u64;
    for hash in vote_hashes {
        if storage
            .pbft()
            .remove_extra_reward_vote_in_batch(&mut batch, hash)
            .is_err()
        {
            return Ok(rejected("PBFT_VOTE_PERSIST_STORAGE_FAILURE"));
        }
    }
    if storage.commit_write_batch_with_sync(batch, false).is_err() {
        return Ok(rejected("PBFT_VOTE_PERSIST_STORAGE_FAILURE"));
    }
    Ok(applied(applied_writes))
}

#[cfg(test)]
mod tests;
