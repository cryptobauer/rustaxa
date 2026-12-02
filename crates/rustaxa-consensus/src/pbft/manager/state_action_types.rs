//! Defines state action plans, effects, and reports.

use super::*;

/// Stable action-intent codes for deterministic PBFT state actions.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftManagerStateActionIntent {
    /// No consensus-side work should be executed for this state action.
    Noop,
    /// Build and propose a fresh PBFT block for the current period/round.
    ProposeNewBlock,
    /// Re-propose the previous round's 2t+1 next-voted value.
    ReproposePreviousRoundNextValue,
    /// Identify the current round leader block and soft-vote it if present.
    IdentifyLeaderAndSoftVote,
    /// Soft-vote the previous round's 2t+1 next-voted value.
    SoftVotePreviousRoundNextValue,
    /// Cert-vote the current round's 2t+1 soft-voted value.
    CertVoteCurrentSoftValue,
    /// Move from certify polling to the finish state.
    GoFinish,
    /// Next-vote the block this node cert-voted in the current round.
    NextVoteCertVotedBlock,
    /// Next-vote the null block hash.
    NextVoteNullBlock,
    /// Next-vote the previous round's 2t+1 next-voted value.
    NextVotePreviousRoundValue,
    /// Next-vote the current round's 2t+1 soft-voted value.
    NextVoteCurrentSoftValue,
}

impl PbftManagerStateActionIntent {
    /// Stable bridge code for the state-action intent.
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Noop => 0,
            Self::ProposeNewBlock => 1,
            Self::ReproposePreviousRoundNextValue => 2,
            Self::IdentifyLeaderAndSoftVote => 3,
            Self::SoftVotePreviousRoundNextValue => 4,
            Self::CertVoteCurrentSoftValue => 5,
            Self::GoFinish => 6,
            Self::NextVoteCertVotedBlock => 7,
            Self::NextVoteNullBlock => 8,
            Self::NextVotePreviousRoundValue => 9,
            Self::NextVoteCurrentSoftValue => 10,
        }
    }

    /// Decodes a stable bridge state-action code.
    pub const fn from_u8(value: u8) -> Self {
        match value {
            1 => Self::ProposeNewBlock,
            2 => Self::ReproposePreviousRoundNextValue,
            3 => Self::IdentifyLeaderAndSoftVote,
            4 => Self::SoftVotePreviousRoundNextValue,
            5 => Self::CertVoteCurrentSoftValue,
            6 => Self::GoFinish,
            7 => Self::NextVoteCertVotedBlock,
            8 => Self::NextVoteNullBlock,
            9 => Self::NextVotePreviousRoundValue,
            10 => Self::NextVoteCurrentSoftValue,
            _ => Self::Noop,
        }
    }
}

/// Stable status codes for PBFT manager state-action planning.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftManagerStateActionStatus {
    /// The plan is usable by the native application runtime.
    Ready,
    /// The supplied state is unknown or unsupported.
    InvalidState,
    /// The supplied fact bundle is internally inconsistent.
    InvalidFact,
}

impl PbftManagerStateActionStatus {
    /// Stable compact code for the state-action status.
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Ready => 0,
            Self::InvalidState => 1,
            Self::InvalidFact => 2,
        }
    }
}

/// Native facts for one PBFT manager state action.
///
/// The fact bundle is intentionally compact and contains only deterministic
/// branch inputs. Application-owned PBFT, vote, proposed-block, and storage
/// services source the facts and execute returned intents; exact signing and
/// transport operations use their named host leaves.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftManagerStateActionFact {
    /// State being executed.
    pub state: PbftManagerRuntimeStateCode,
    /// Current PBFT period.
    pub period: u64,
    /// Current PBFT round.
    pub round: u64,
    /// Current PBFT step.
    pub step: u64,
    /// Elapsed milliseconds in the current round.
    pub elapsed_round_ms: u64,
    /// Elapsed milliseconds in the current second finish step.
    pub elapsed_finish_poll_ms: u64,
    /// PBFT deadline for the current round in milliseconds.
    pub deadline_ms: u64,
    /// Current round lambda in milliseconds.
    pub current_round_lambda_ms: u64,
    /// Polling interval used by the native application loop.
    pub polling_interval_ms: u64,
    /// Whether the previous round has 2t+1 next votes for null.
    pub has_previous_round_next_null: bool,
    /// Whether the previous round has 2t+1 next votes for a block value.
    pub has_previous_round_next_value: bool,
    /// Previous round 2t+1 next-voted block value, when present.
    pub previous_round_next_value_hash: [u8; 32],
    /// Whether the current round has 2t+1 soft votes for a block value.
    pub has_current_round_soft_value: bool,
    /// Current round 2t+1 soft-voted block value, when present.
    pub current_round_soft_value_hash: [u8; 32],
    /// Whether this node already cert-voted a block in this round.
    pub has_cert_voted_block: bool,
    /// Current round cert-voted block hash, when present.
    pub cert_voted_block_hash: [u8; 32],
    /// Whether this node already emitted a next vote for a soft-voted value.
    pub already_next_voted_value: bool,
    /// Whether this node already emitted a null-block next vote.
    pub already_next_voted_null: bool,
}

/// Side-effect-free PBFT manager state-action plan.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftManagerStateActionPlan {
    /// Planning status.
    pub status: PbftManagerStateActionStatus,
    /// Primary action intent for the application runtime.
    pub primary_intent: PbftManagerStateActionIntent,
    /// Hash argument for the primary intent, if applicable.
    pub primary_hash: [u8; 32],
    /// Secondary action intent for states that can emit two vote attempts.
    pub secondary_intent: PbftManagerStateActionIntent,
    /// Hash argument for the secondary intent, if applicable.
    pub secondary_hash: [u8; 32],
    /// Planned value for `go_finish_state_`.
    pub go_finish_state: bool,
    /// Planned value for `loop_back_finish_state_`.
    pub loop_back_finish_state: bool,
    /// Stable error detail for rejected facts.
    pub error_code: String,
}

/// One ordered PBFT manager state-action effect for the application runtime.
///
/// Inputs:
/// - `intent` names the live action the native runtime must execute.
/// - `hash` carries the block hash argument for intents that need one.
/// - `request_proposed_block_sidecar` and the identity fields are set for
///   effects whose runtime step must resolve a proposed PBFT block before vote
///   generation or re-proposal.
///
/// Invariants:
/// - Effects are emitted in the order Rust expects them to run.
/// - The application runtime must not reorder effects or infer extra branch
///   work outside this list.
/// - Rust owns proposed-block resolution, vote generation, storage mutation,
///   and gossip planning; only exact signing/transport operations reach host
///   leaf ports.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftManagerStateActionEffect {
    /// Effect intent for the application runtime.
    pub intent: PbftManagerStateActionIntent,
    /// Hash argument for the effect, if applicable.
    pub hash: [u8; 32],
    /// True when the runtime must resolve and admit the proposed block.
    pub request_proposed_block_sidecar: bool,
    /// Proposed-block sidecar hash requested by Rust.
    pub proposed_block_sidecar_hash: [u8; 32],
    /// Proposed-block sidecar period requested by Rust.
    pub proposed_block_sidecar_period: u64,
}

/// Ordered PBFT manager state-action effect plan.
///
/// This is the effect-oriented successor surface for
/// `plan_pbft_manager_state_action`. It keeps the same deterministic branch
/// decisions but returns an ordered effect vector so the native application
/// runtime can use one loop for value proposal, filter, certify, first finish,
/// and finish polling. Empty `effects` is a valid no-op plan.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftManagerStateActionEffectPlan {
    /// Planning status.
    pub status: PbftManagerStateActionStatus,
    /// Ordered live effects to execute.
    pub effects: Vec<PbftManagerStateActionEffect>,
    /// Planned value for `go_finish_state_`.
    pub go_finish_state: bool,
    /// Planned value for `loop_back_finish_state_`.
    pub loop_back_finish_state: bool,
    /// Stable error detail for rejected facts.
    pub error_code: String,
}

/// Status for a Rust-owned PBFT manager state-action effect session.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftManagerStateActionSessionStatus {
    /// The session is active and may yield more effects.
    Active,
    /// All planned effects completed successfully.
    Complete,
    /// The original fact bundle was rejected by the planner.
    RejectedFact,
    /// A report did not match the pending cursor/intent.
    EffectMismatch,
    /// The report used an unknown result code.
    InvalidReport,
    /// The runtime reported a live-check or proposed-block failure.
    EffectFailed,
    /// A physical leaf or runtime contract failed.
    ContractError,
}

impl PbftManagerStateActionSessionStatus {
    /// Stable compact code for the session status.
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Active => 0,
            Self::Complete => 1,
            Self::RejectedFact => 2,
            Self::EffectMismatch => 3,
            Self::InvalidReport => 4,
            Self::EffectFailed => 5,
            Self::ContractError => 6,
        }
    }
}

/// Result code reported after executing one state-action effect.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftManagerStateActionEffectResultCode {
    /// The executor applied the effect or completed its no-progress live check.
    Applied,
    /// The effect was valid but produced no mutation.
    SkippedNoWork,
    /// A required live block, vote, or sidecar was unavailable.
    SkippedMissingLiveObject,
    /// A live compatibility check rejected the effect.
    RejectedLiveCheck,
    /// Unknown compact result code.
    Unknown,
    /// The executor hit an unsupported effect, exception, or contract error.
    ExecutorError,
}

impl PbftManagerStateActionEffectResultCode {
    /// Stable compact code for effect reports.
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Applied => 0,
            Self::SkippedNoWork => 1,
            Self::SkippedMissingLiveObject => 2,
            Self::RejectedLiveCheck => 3,
            Self::Unknown => 254,
            Self::ExecutorError => 255,
        }
    }

    /// Decodes a stable compact code.
    pub const fn from_u8(value: u8) -> Self {
        match value {
            0 => Self::Applied,
            1 => Self::SkippedNoWork,
            2 => Self::SkippedMissingLiveObject,
            3 => Self::RejectedLiveCheck,
            254 => Self::Unknown,
            255 => Self::ExecutorError,
            _ => Self::Unknown,
        }
    }
}

/// Report supplied by the application runtime after a Rust-planned effect.
///
/// Inputs:
/// - `cursor` and `intent` must match the pending effect returned by Rust.
/// - `result` reports whether the live executor accepted the effect.
/// - `error_code` carries executor diagnostics for rejected effects.
///
/// Invariants:
/// - Rust validates report ordering before advancing the effect cursor.
/// - Reports do not carry live objects; native services retain proposed-block
///   resolution and state mutation authority.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftManagerStateActionEffectReport {
    /// Cursor returned with the pending effect.
    pub cursor: u32,
    /// Effect intent the application runtime attempted to execute.
    pub intent: PbftManagerStateActionIntent,
    /// Executor result.
    pub result: PbftManagerStateActionEffectResultCode,
    /// Optional executor diagnostic for rejected effects.
    pub error_code: String,
}

/// One step from a Rust-owned PBFT manager state-action effect session.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftManagerStateActionSessionStep {
    /// Session status after the last report.
    pub status: PbftManagerStateActionSessionStatus,
    /// Monotonic effect cursor.
    pub cursor: u32,
    /// True when `effect` contains work for the application runtime.
    pub has_effect: bool,
    /// Pending effect for native runtime execution.
    pub effect: PbftManagerStateActionEffect,
    /// Planned value for `go_finish_state_`.
    pub go_finish_state: bool,
    /// Planned value for `loop_back_finish_state_`.
    pub loop_back_finish_state: bool,
    /// True when the session reached a terminal status.
    pub complete: bool,
    /// True when the application runtime may continue native follow-up routing.
    pub can_continue: bool,
    /// Stable diagnostic code for observability consumers.
    pub error_code: String,
}
