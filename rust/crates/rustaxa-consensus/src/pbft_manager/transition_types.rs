//! Defines lifecycle transition plans and their storage results.

use super::*;

/// Stable transition-kind codes for PBFT manager cursor mutation planning.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftManagerTransitionKind {
    /// Reset the consensus cursor for a new round.
    ResetConsensus,
    /// Move from value-proposal to filtering.
    ToFilter,
    /// Move from filtering to certifying.
    ToCertify,
    /// Move from certifying to first finish.
    ToFinish,
    /// Move from first finish to finish polling.
    ToFinishPolling,
    /// Loop from finish polling back to first finish.
    LoopBackFinish,
    /// Delay certify polling without changing phase.
    DelayCertifyPoll,
    /// Delay finish polling without changing phase.
    DelayFinishPoll,
    /// Unknown compact transition code.
    Unknown,
}

impl PbftManagerTransitionKind {
    /// Stable bridge code for this transition kind.
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::ResetConsensus => 0,
            Self::ToFilter => 1,
            Self::ToCertify => 2,
            Self::ToFinish => 3,
            Self::ToFinishPolling => 4,
            Self::LoopBackFinish => 5,
            Self::DelayCertifyPoll => 6,
            Self::DelayFinishPoll => 7,
            Self::Unknown => 254,
        }
    }

    /// Decodes a stable bridge transition code.
    pub const fn from_u8(value: u8) -> Self {
        match value {
            0 => Self::ResetConsensus,
            1 => Self::ToFilter,
            2 => Self::ToCertify,
            3 => Self::ToFinish,
            4 => Self::ToFinishPolling,
            5 => Self::LoopBackFinish,
            6 => Self::DelayCertifyPoll,
            7 => Self::DelayFinishPoll,
            _ => Self::Unknown,
        }
    }
}

/// Stable status codes for PBFT manager transition planning.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftManagerTransitionStatus {
    /// The transition plan is usable by the C++ executor.
    Ready,
    /// The supplied transition kind is unknown.
    InvalidKind,
    /// The supplied facts are internally inconsistent.
    InvalidFact,
}

impl PbftManagerTransitionStatus {
    /// Stable bridge code for the transition status.
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Ready => 0,
            Self::InvalidKind => 1,
            Self::InvalidFact => 2,
        }
    }
}

/// C++-originated facts for one PBFT manager cursor/status transition.
///
/// The fact bundle contains only scalar state, timing, and already-sourced
/// network vote progress. Rust decides the resulting manager cursor, lambda,
/// next-step deadline, manager-status resets, durable storage commit, and
/// runtime publication. C++ remains the executor only for returned
/// VoteManager, live-sidecar, timer, and compatibility logging effects.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftManagerTransitionFact {
    /// Transition kind requested by the runtime cursor.
    pub kind: PbftManagerTransitionKind,
    /// Current PBFT period.
    pub period: u64,
    /// Current PBFT round.
    pub round: u64,
    /// Current PBFT step.
    pub step: u64,
    /// Target round for `ResetConsensus`; ignored by phase transitions.
    pub target_round: u64,
    /// Current round lambda before the transition.
    pub current_round_lambda_ms: u64,
    /// Lambda calculated for the target round under Cacti.
    pub target_round_lambda_ms: u64,
    /// Genesis/default lambda used before Cacti and for exponential reset.
    pub default_lambda_ms: u64,
    /// Maximum exponential lambda.
    pub max_exponential_lambda_ms: u64,
    /// Odd step where exponential backoff starts.
    pub max_steps: u64,
    /// Greatest network t+1 next-voting step already sourced by C++.
    pub network_next_voting_step: u64,
    /// PBFT deadline for the current round in milliseconds.
    pub deadline_ms: u64,
    /// Polling interval used by finish polling.
    pub polling_interval_ms: u64,
    /// Current `next_step_time_ms_`.
    pub next_step_time_ms: u64,
    /// Whether the target period is on the Cacti hardfork.
    pub cacti_hardfork: bool,
    /// Whether a cert-voted block sidecar exists and may need removal.
    pub has_cert_voted_block: bool,
    /// Whether an executed PBFT block flag is set and requires executor reset.
    pub executed_pbft_block: bool,
}

/// External/configuration inputs for a runtime-derived lifecycle transition.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct PbftManagerLifecycleTransitionRequest {
    pub kind: PbftManagerTransitionKind,
    pub target_period: u64,
    pub target_round: u64,
    pub has_network_next_voting_step: bool,
    pub network_next_voting_step: u64,
}

/// Side-effect-free plan for one PBFT manager cursor/status transition.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftManagerTransitionPlan {
    /// Planning status.
    pub status: PbftManagerTransitionStatus,
    /// Transition kind echoed back for executor validation.
    pub kind: PbftManagerTransitionKind,
    /// Planned PBFT state after the transition.
    pub new_state: PbftManagerRuntimeStateCode,
    /// Planned round after the transition.
    pub new_round: u64,
    /// Planned step after the transition.
    pub new_step: u64,
    /// Planned current-round lambda in milliseconds.
    pub current_round_lambda_ms: u64,
    /// Planned next-step deadline in milliseconds.
    pub next_step_time_ms: u64,
    /// Persist the planned round field.
    pub persist_round: bool,
    /// Persist the planned step field.
    pub persist_step: bool,
    /// Reset next-voted manager status bits and live flags.
    pub reset_next_voted_statuses: bool,
    /// Remove the saved cert-voted block if present.
    pub remove_cert_voted_block: bool,
    /// Clear local own-vote records through the native PBFT service.
    pub clear_own_votes: bool,
    /// Clear current-round broadcast bookkeeping.
    pub clear_broadcasted_votes: bool,
    /// Reset current-round broadcast counters.
    pub reset_broadcast_counters: bool,
    /// Reset the executed-block manager status after period finalization.
    pub reset_executed_block_status: bool,
    /// Reset current round start time in C++.
    pub reset_current_round_start: bool,
    /// Reset second-finish polling start time in C++.
    pub reset_second_finish_start: bool,
    /// Set the certify-step log flag.
    pub print_cert_step_info: bool,
    /// Set the second-finish-step log flag.
    pub print_second_finish_step_info: bool,
    /// Stable error detail for rejected facts.
    pub error_code: String,
}

/// Durable storage result for one PBFT manager transition commit.
///
/// Inputs:
/// - Produced only by Rust-owned PBFT manager transition storage helpers.
///
/// Outputs:
/// - `status` records whether the storage commit applied or was rejected.
/// - `applied_writes` reports the number of manager/status/vote rows written
///   or removed before commit.
/// - `error_code` is stable bridge-facing detail for rejected plans, overflow,
///   storage write failure, or commit failure.
///
/// Invariants and edge behavior:
/// - Rejected results are returned before the Rust runtime cursor is advanced.
/// - Rejected write batches are dropped by ownership; callers must not update
///   C++ mirrors or runtime snapshots for rejected results.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftManagerTransitionStorageResult {
    /// Stable storage-apply status.
    pub status: PbftManagerTransitionStorageStatus,
    /// Number of durable writes/deletes requested by the accepted commit.
    pub applied_writes: u64,
    /// Stable rejection detail, empty for applied commits.
    pub error_code: String,
}

/// Stable storage-apply status for PBFT manager transition commits.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftManagerTransitionStorageStatus {
    /// The Rust-owned storage batch committed.
    Applied,
    /// The plan or storage operation was rejected without advancing runtime
    /// state.
    Rejected,
}

impl PbftManagerTransitionStorageStatus {
    /// Stable bridge code for the transition storage result.
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Applied => 0,
            Self::Rejected => 1,
        }
    }
}
