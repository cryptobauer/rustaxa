//! Defines PBFT block validation requirements and reports.

use super::*;

/// A missing FinalChain hash or DAG order can require a retry. An invalid result means that
/// the check ran and failed.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftManagerBlockValidationFactStatus {
    /// The fact has not been supplied yet.
    NotChecked,
    /// The live check accepted the fact.
    Valid,
    /// The live check rejected the fact.
    Invalid,
    /// The live check could not resolve required data.
    Missing,
    /// The check is not required for this block/context.
    NotRequired,
    /// Unknown status.
    Unknown,
}

/// Native result of preparing one PBFT candidate's canonical DAG payload.
///
/// The variants distinguish valid, unavailable order/materialization,
/// order-hash mismatch, and PBFT gas-limit rejection. Only `Valid` publishes a
/// cache entry.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftCandidateDagPreparationStatus {
    /// The canonical payload was validated and is cached by anchor.
    Valid,
    /// Candidate period/order or one canonical DAG block was unavailable.
    Missing,
    /// The canonical ordered-block hash differs from the candidate hash.
    OrderHashInvalid,
    /// The legacy divergence rule required a weight check and it exceeded the limit.
    WeightInvalid,
}

impl PbftManagerBlockValidationFactStatus {
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::NotChecked => 0,
            Self::Valid => 1,
            Self::Invalid => 2,
            Self::Missing => 3,
            Self::NotRequired => 4,
            Self::Unknown => 254,
        }
    }

    pub const fn from_u8(value: u8) -> Self {
        match value {
            0 => Self::NotChecked,
            1 => Self::Valid,
            2 => Self::Invalid,
            3 => Self::Missing,
            4 => Self::NotRequired,
            _ => Self::Unknown,
        }
    }
}

/// Next live check PBFT block validation planning.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftManagerBlockValidationNextCheck {
    /// No further live check is needed.
    None,
    /// Validate the block's previous PBFT hash against the current PBFT chain.
    CheckPbftChain,
    /// Validate the PBFT block FinalChain/state-root hash.
    ValidateFinalChainHash,
    /// Check reward-vote availability/validity for the candidate block.
    CheckRewardVotes,
    /// Reserved check code `3`. The planner checks extra data directly.
    ValidateExtraData,
    /// Compare the embedded pillar block hash against the local pillar block.
    ValidatePillarBlock,
    /// Resolve and verify DAG order for the candidate pivot.
    CheckDagOrder,
    /// Reserved ABI code for legacy DAG weight rechecks.
    ///
    /// `CheckDagOrder` now includes DAG-order and weight validation. Stale
    /// sessions that still report this check are treated as contract errors.
    CheckDagWeight,
    /// Unknown status.
    Unknown,
}

impl PbftManagerBlockValidationNextCheck {
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::None => 255,
            Self::CheckPbftChain => 0,
            Self::ValidateFinalChainHash => 1,
            Self::CheckRewardVotes => 2,
            Self::ValidateExtraData => 3,
            Self::ValidatePillarBlock => 4,
            Self::CheckDagOrder => 5,
            Self::CheckDagWeight => 6,
            Self::Unknown => 254,
        }
    }
}

/// PBFT block-validation runtime action.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftManagerBlockValidationAction {
    /// Perform `next_check` and report the result to the planner.
    RunCheck,
    /// The block is accepted by all required checks.
    Accept,
    /// The block is rejected by a supplied fact.
    Reject,
    /// The FinalChain/state-root fact is missing and the caller may wait/retry.
    WaitForFinalization,
    /// Supplied facts violate the validation contract.
    ContractError,
}

impl PbftManagerBlockValidationAction {
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::RunCheck => 0,
            Self::Accept => 1,
            Self::Reject => 2,
            Self::WaitForFinalization => 3,
            Self::ContractError => 255,
        }
    }
}

/// Final PBFT block-validation status.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftManagerBlockValidationStatus {
    /// The requested check has no result yet.
    Pending,
    /// All required checks accepted the PBFT block.
    Accepted,
    /// Previous PBFT hash/chain validation failed.
    PbftChainInvalid,
    /// FinalChain/state-root validation is behind execution.
    FinalChainHashMissing,
    /// FinalChain/state-root validation rejected the block.
    FinalChainHashInvalid,
    /// Reward votes rejected the block.
    RewardVotesInvalid,
    /// Extra-data shape rejected the block.
    ExtraDataInvalid,
    /// Embedded/local pillar block facts rejected the block.
    PillarBlockInvalid,
    /// DAG order could not be resolved.
    DagOrderMissing,
    /// DAG order hash rejected the block.
    DagOrderInvalid,
    /// DAG block weight rejected the block.
    DagWeightInvalid,
    /// Supplied facts violate the validation contract.
    InvalidBridgeFacts,
}

impl PbftManagerBlockValidationStatus {
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Pending => 0,
            Self::Accepted => 1,
            Self::PbftChainInvalid => 2,
            Self::FinalChainHashMissing => 3,
            Self::FinalChainHashInvalid => 4,
            Self::RewardVotesInvalid => 5,
            Self::ExtraDataInvalid => 6,
            Self::PillarBlockInvalid => 7,
            Self::DagOrderMissing => 8,
            Self::DagOrderInvalid => 9,
            Self::DagWeightInvalid => 10,
            Self::InvalidBridgeFacts => 255,
        }
    }
}

/// Candidate identity and policy stay fixed while validation progresses. A missing
/// FinalChain hash can require a wait and retry during sync.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftManagerBlockValidationFact {
    /// Candidate PBFT block hash.
    pub block_hash: H256,
    /// Candidate PBFT period.
    pub period: u64,
    /// Candidate pivot DAG block hash.
    pub pivot_hash: H256,
    /// True when the pivot hash is the null DAG anchor.
    pub pivot_is_null: bool,
    /// True when this validation context requires DAG order/hash validation.
    pub dag_order_required: bool,
    /// True when the active hardfork requires PBFT block extra data.
    pub extra_data_required: bool,
    /// True when the candidate PBFT block contains extra data.
    pub extra_data_present: bool,
    /// True when the candidate extra data contains a pillar block hash.
    pub extra_data_pillar_hash_present: bool,
    /// True when hardfork rules require local pillar-block hash comparison.
    pub pillar_block_required: bool,
    /// PBFT-chain previous-hash validation status.
    pub pbft_chain_status: PbftManagerBlockValidationFactStatus,
    /// FinalChain/state-root validation status.
    pub final_chain_hash_status: PbftManagerBlockValidationFactStatus,
    /// Reward-vote validation status.
    pub reward_votes_status: PbftManagerBlockValidationFactStatus,
    /// Pillar block validation status.
    pub pillar_block_status: PbftManagerBlockValidationFactStatus,
    /// DAG order lookup/hash validation status.
    pub dag_order_status: PbftManagerBlockValidationFactStatus,
    /// DAG order cumulative weight validation status.
    pub dag_weight_status: PbftManagerBlockValidationFactStatus,
}

/// Validation decision or next check for a candidate block.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftManagerBlockValidationPlan {
    pub action: PbftManagerBlockValidationAction,
    /// Current validation status.
    pub status: PbftManagerBlockValidationStatus,
    /// Next live-object check requested when `action == RunCheck`.
    pub next_check: PbftManagerBlockValidationNextCheck,
    pub error_code: &'static str,
}

/// FinalChain-hash composition status for PBFT proposal and sync validation.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftManagerFinalChainHashStatus {
    /// Candidate hash matches the local FinalChain block hash for the period.
    Valid,
    /// FinalChain has not produced a finalized block for the requested period.
    Missing,
    /// Candidate hash does not match the local FinalChain block hash.
    Invalid,
    /// Unknown status code.
    Unknown,
}

impl PbftManagerFinalChainHashStatus {
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Valid => 0,
            Self::Missing => 1,
            Self::Invalid => 2,
            Self::Unknown => 255,
        }
    }

    pub const fn from_u8(value: u8) -> Self {
        match value {
            0 => Self::Valid,
            1 => Self::Missing,
            2 => Self::Invalid,
            _ => Self::Unknown,
        }
    }
}

/// Result of validating a candidate FinalChain hash for one PBFT period.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftManagerFinalChainHashValidationResult {
    /// Validation status after comparing candidate and local FinalChain hash.
    pub status: PbftManagerFinalChainHashStatus,
    /// Expected FinalChain hash when status is `Valid` or `Invalid`.
    pub expected_hash: H256,
    /// Stable error code for the validation outcome.
    pub error_code: String,
}
