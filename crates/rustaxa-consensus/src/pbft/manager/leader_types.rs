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
    /// C++ could not resolve or validate the proposed block for the vote.
    BlockMissingOrInvalid,
    /// The vote did not carry a positive proposer weight.
    InvalidVoteWeight,
    /// Unknown bridge status.
    Unknown,
}

/// Validation result for a proposed PBFT block candidate.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftManagerLeaderBlockValidationStatus {
    /// The block was already marked valid in the proposed-block sidecar.
    AlreadyValid,
    /// C++ live validation accepted the block.
    Validated,
    /// C++ live validation rejected the block.
    Rejected,
    /// Unknown bridge status.
    Unknown,
}

impl PbftManagerLeaderBlockValidationStatus {
    /// Stable bridge code for proposed-block validation status.
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::AlreadyValid => 0,
            Self::Validated => 1,
            Self::Rejected => 2,
            Self::Unknown => 254,
        }
    }

    /// Decodes a stable bridge status code.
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
    /// Stable bridge code for the candidate status.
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

    /// Decodes a stable bridge status code.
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

/// Live facts for one proposal vote before Rust derives candidate status.
///
/// Inputs:
/// - `vote_hash`, `block_hash`, `period`, `credential`, and
///   `voter_public_key` identify and rank the proposal vote.
/// - `weight_found` and `weight` describe the validated proposer weight.
/// - `block_in_chain`, `proposed_block_found`, and `block_validation_status`
///   summarize C++ live sidecar/PBFT-chain/DAG validation without deciding
///   candidate eligibility in C++.
/// - `pivot_hash` is the proposed block pivot hash when the block was found.
///
/// Outputs are produced by `plan_pbft_manager_leader_candidates`.
///
/// Invariants:
/// - Rust owns the legacy candidate-status derivation and ranking.
/// - C++ remains responsible for live object lookup and block validation until
///   those dependencies move into Rust.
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
    /// True when the proposed-block sidecar resolved the block.
    pub proposed_block_found: bool,
    /// Proposed-block validation status.
    pub block_validation_status: PbftManagerLeaderBlockValidationStatus,
    /// Pivot DAG hash for a found proposed block.
    pub pivot_hash: H256,
}

/// Rust-owned outcome for PBFT leader candidate selection.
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
    /// Stable bridge code for the selection status.
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Selected => 0,
            Self::Empty => 1,
            Self::NoEligibleCandidate => 2,
            Self::InvalidFact => 3,
        }
    }
}

/// Candidate facts for deterministic PBFT leader selection.
///
/// Inputs:
/// - `vote_hash` and `block_hash` identify the live C++ objects to materialize
///   after Rust selection.
/// - `credential` is the 64-byte VRF output from the proposal vote.
/// - `voter_public_key` is the 64-byte secp256k1 public key recovered from the
///   vote signature.
/// - `weight` is the already-validated proposer vote weight.
/// - `status` and `pivot_hash` summarize C++ live-object resolution and
///   candidate validation. Rust uses these facts only after applying legacy
///   proposal ranking.
///
/// Outputs are produced by `plan_pbft_manager_leader_selection`.
///
/// Invariants:
/// - Candidate ordering is computed from the legacy minimum of
///   `sha3(rlp([credential, voter_public_key, i]))` for `i = 1..=weight`.
/// - Duplicate rank hashes retain the last input candidate, matching legacy
///   `std::map<h256, vote>` assignment behavior.
/// - Null-anchor candidates are eligible only as a fallback when no non-null
///   candidate wins.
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

/// Side-effect-free PBFT leader selection plan.
///
/// The selected hashes identify the C++ live vote/block pair to return from the
/// shim. Empty and rejected plans return zero hashes and `selected = false`.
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
    /// Stable diagnostic code for bridge/log consumers.
    pub error_code: &'static str,
}

/// Proposed-block command emitted by grouped PBFT candidate planning.
///
/// C++ applies this command to mark a proposed PBFT block valid only after Rust
/// has accepted the corresponding validation report.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftManagerLeaderValidBlockCommand {
    /// PBFT period for the proposed block.
    pub period: u64,
    /// Proposed PBFT block hash to mark valid.
    pub block_hash: H256,
}

/// Grouped PBFT leader-candidate plan.
///
/// The selection fields mirror `PbftManagerLeaderSelectionPlan`. The
/// `valid_blocks` commands are emitted for unmarked candidate blocks whose live
/// validation was reported as accepted, keeping proposed-block status mutation
/// under the Rust-planned route.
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
    /// Proposed blocks that C++ should mark valid.
    pub valid_blocks: Vec<PbftManagerLeaderValidBlockCommand>,
    /// Stable diagnostic code for bridge/log consumers.
    pub error_code: &'static str,
}
