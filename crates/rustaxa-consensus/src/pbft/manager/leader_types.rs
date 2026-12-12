//! Defines leader candidate, selection, and validation facts.

use super::*;

/// Live-object availability status for one proposed PBFT leader candidate.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftManagerLeaderCandidateStatus {
    /// The candidate block resolved, passed current validation, and can be selected.
    Ready,
    /// The proposal vote pointed at the null PBFT block hash and must be ignored.
    NullVoteBlockHash,
    /// The candidate PBFT block is already present in the local PBFT chain.
    BlockInChain,
    /// The proposed block was unavailable or failed validation.
    BlockMissingOrInvalid,
    /// The vote did not carry a positive proposer weight.
    InvalidVoteWeight,
    /// Unknown status.
    Unknown,
}

/// Validation result for a proposed PBFT block candidate.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftManagerLeaderBlockValidationStatus {
    /// The proposal index already records this block as valid.
    AlreadyValid,
    /// The block passed validation.
    Validated,
    /// The block failed validation.
    Rejected,
    /// Unknown status.
    Unknown,
}

impl PbftManagerLeaderBlockValidationStatus {
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::AlreadyValid => 0,
            Self::Validated => 1,
            Self::Rejected => 2,
            Self::Unknown => 254,
        }
    }

    pub const fn from_u8(value: u8) -> Self {
        match value {
            0 => Self::AlreadyValid,
            1 => Self::Validated,
            2 => Self::Rejected,
            _ => Self::Unknown,
        }
    }
}

impl PbftManagerLeaderCandidateStatus {
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Ready => 0,
            Self::NullVoteBlockHash => 1,
            Self::BlockInChain => 2,
            Self::BlockMissingOrInvalid => 3,
            Self::InvalidVoteWeight => 4,
            Self::Unknown => 254,
        }
    }

    pub const fn from_u8(value: u8) -> Self {
        match value {
            0 => Self::Ready,
            1 => Self::NullVoteBlockHash,
            2 => Self::BlockInChain,
            3 => Self::BlockMissingOrInvalid,
            4 => Self::InvalidVoteWeight,
            _ => Self::Unknown,
        }
    }
}

/// The weight and credential determine rank. Chain membership and block validation
/// determine whether the ranked candidate can win.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftManagerLeaderCandidateInputFact {
    /// Signed proposal vote hash.
    pub vote_hash: H256,
    /// Proposed PBFT block hash from the proposal vote.
    pub block_hash: H256,
    /// Vote period used for live block lookup.
    pub period: u64,
    /// Proposal vote VRF output.
    pub credential: [u8; 64],
    /// Recovered voter public key.
    pub voter_public_key: [u8; 64],
    /// True when proposer weight was present on the live vote.
    pub weight_found: bool,
    /// Validated proposer vote weight.
    pub weight: u64,
    /// True when the proposed block is already in the PBFT chain.
    pub block_in_chain: bool,
    /// Whether the index contains the proposed block.
    pub proposed_block_found: bool,
    /// Proposed-block validation status.
    pub block_validation_status: PbftManagerLeaderBlockValidationStatus,
    /// Pivot DAG hash for a found proposed block.
    pub pivot_hash: H256,
}

/// Outcome for PBFT leader candidate selection.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftManagerLeaderSelectionStatus {
    /// A leader block/vote pair was selected.
    Selected,
    /// No proposal vote facts were supplied.
    Empty,
    /// Candidate facts were present, but none were selectable.
    NoEligibleCandidate,
    /// One or more candidate facts were malformed.
    InvalidFact,
}

impl PbftManagerLeaderSelectionStatus {
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Selected => 0,
            Self::Empty => 1,
            Self::NoEligibleCandidate => 2,
            Self::InvalidFact => 3,
        }
    }
}

/// A proposal's rank is the minimum hash of the RLP list `[credential, voter_public_key,
/// i]` for `i = 1..=weight`. The last candidate with the same rank replaces earlier
/// candidates. A null anchor can win only if no eligible non-null anchor remains.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftManagerLeaderCandidateFact {
    /// Signed proposal vote hash.
    pub vote_hash: H256,
    /// Proposed PBFT block hash.
    pub block_hash: H256,
    /// Vote period used for live block lookup.
    pub period: u64,
    /// Proposal vote VRF output.
    pub credential: [u8; 64],
    /// Recovered voter public key.
    pub voter_public_key: [u8; 64],
    /// Validated proposal vote weight.
    pub weight: u64,
    /// Candidate live-object/validation status.
    pub status: PbftManagerLeaderCandidateStatus,
    /// Pivot DAG hash for a ready candidate block.
    pub pivot_hash: H256,
}

/// Empty and rejected selections have zero hashes and `selected = false`.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftManagerLeaderSelectionPlan {
    /// Selection status.
    pub status: PbftManagerLeaderSelectionStatus,
    /// True when `selected_vote_hash` and `selected_block_hash` are meaningful.
    pub selected: bool,
    /// Selected proposal vote hash.
    pub selected_vote_hash: H256,
    /// Selected PBFT block hash.
    pub selected_block_hash: H256,
    /// Selected vote period.
    pub selected_period: u64,
    /// True when the selected block is the null-anchor fallback.
    pub selected_from_null_anchor: bool,
    pub error_code: &'static str,
}

/// Marks a previously unmarked proposal valid after validation succeeds.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftManagerLeaderValidBlockCommand {
    /// PBFT period for the proposed block.
    pub period: u64,
    /// Proposed PBFT block hash to mark valid.
    pub block_hash: H256,
}

/// The validity updates can include validated candidates that did not win.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftManagerLeaderCandidatePlan {
    /// Selection status.
    pub status: PbftManagerLeaderSelectionStatus,
    /// True when `selected_vote_hash` and `selected_block_hash` are meaningful.
    pub selected: bool,
    /// Selected proposal vote hash.
    pub selected_vote_hash: H256,
    /// Selected PBFT block hash.
    pub selected_block_hash: H256,
    /// Selected vote period.
    pub selected_period: u64,
    /// True when the selected block is the null-anchor fallback.
    pub selected_from_null_anchor: bool,
    /// Proposals whose validity can now be cached.
    pub valid_blocks: Vec<PbftManagerLeaderValidBlockCommand>,
    pub error_code: &'static str,
}
