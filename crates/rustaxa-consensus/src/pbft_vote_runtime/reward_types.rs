//! Defines reward vote requests and snapshots.

use super::*;

/// Rust-owned coordinates of the authoritative reward-vote certificate.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct RewardVoteCursor {
    pub period: u64,
    pub round: u64,
    pub step: u64,
    pub block_hash: H256,
}

/// Result of committing a reward cursor after durable reset persistence.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct RewardVoteCursorCommitResult {
    pub status: RewardVoteCursorCommitStatus,
    pub cursor: RewardVoteCursor,
    pub reset_generation: u64,
    pub error_code: &'static str,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum RewardVoteCursorCommitStatus {
    /// A newer durable cursor was published to live state.
    Applied,
    /// The exact durable cursor was already current.
    AlreadyCurrent,
    /// Identity, generation, durability, or monotonicity validation failed.
    Rejected,
}

impl RewardVoteCursorCommitStatus {
    /// Returns the stable CXX status code.
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Applied => 0,
            Self::AlreadyCurrent => 1,
            Self::Rejected => 2,
        }
    }
}

/// Reward-vote cursor snapshot used by Rust-native service code paths.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct RewardVoteCursorSnapshot {
    /// Whether a persisted reward cursor exists.
    pub found: bool,
    /// Reward cursor period when present.
    pub period: u64,
    /// Reward cursor round when present.
    pub round: u64,
    /// Reward cursor step when present.
    pub step: u64,
    /// Reward cursor block hash when present.
    pub block_hash: H256,
}

/// Payload snapshot for the current reward-vote cursor and matching records.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct RewardVotePayloadSnapshot {
    /// Reward cursor snapshot.
    pub cursor: RewardVoteCursorSnapshot,
    /// Canonical weighted payloads selected by the active cursor.
    pub records: Vec<PbftVotePayloadRecord>,
}

/// Service input for one native reward-vote reset transaction.
///
/// The identity must match the retained cert `2t+1` mapping exactly. `sync`
/// controls only RocksDB durability; it does not change validation, ordering,
/// or live cursor publication.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct RewardVoteResetApplyRequest {
    /// Reward-vote period.
    pub period: u64,
    /// Reward-vote round.
    pub round: u64,
    /// Reward-vote step.
    pub step: u64,
    /// Reward-vote block hash.
    pub block_hash: H256,
    /// Storage sync flag forwarded to storage write-set apply.
    pub sync: bool,
}

/// Narrow native request for constructing a reward-vote reset stage.
///
/// `requested` preserves the finalization-plan gate while [`RewardVoteCursor`]
/// carries the exact cert identity that must match native verified-vote state.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct RewardVoteResetPrepareRequest {
    /// Whether the accepted PBFT finalization plan requested a reward reset.
    pub requested: bool,
    /// Exact certified-vote identity whose weighted bundle must be retained.
    pub cursor: RewardVoteCursor,
}

/// Service input for publishing a cursor after a broader finalization batch.
///
/// The generation must be the active storage-authenticated reset generation.
/// The durable cursor and canonical bundle must match `cursor` byte-for-byte.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct RewardVoteCursorCommitRequest {
    /// Reward-vote cursor to publish.
    pub cursor: RewardVoteCursor,
    /// Reward reset generation returned by reset storage apply.
    pub reset_generation: u64,
}

/// Rust-owned PBFT reward-vote selection with retained weighted payloads.
///
/// The selection mirrors legacy reward-vote lookup order while keeping the
/// candidate construction and payload resolution under the vote admission
/// runtime that owns verified-vote metadata and retained bytes.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftRewardVotePayloadSelection {
    /// True when the PBFT block reward-vote references are accepted.
    pub accepted: bool,
    /// Stable reward-vote selection status.
    pub status: PbftRewardVotesStatus,
    /// Reward period used for lookup.
    pub selected_period: u64,
    /// Round that satisfied the requested vote hashes.
    pub selected_round: u64,
    /// Reward block hash used for lookup.
    pub selected_block_hash: H256,
    /// Requested vote hashes in PBFT-block order when accepted.
    pub selected_vote_hashes: Vec<H256>,
    /// Retained weighted records in the same order as `selected_vote_hashes`.
    pub selected_records: Vec<PbftVotePayloadRecord>,
    /// First missing vote hash when selection failed or payload retention is incomplete.
    pub missing_vote_hash: Option<H256>,
}
