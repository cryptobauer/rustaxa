//! Defines payload and admission results returned by the vote runtime.

use super::*;

/// Canonical and weighted PBFT vote payloads retained for one admitted vote.
///
/// `slashing` is the unweighted signed vote payload used for double-vote proof
/// calldata. `weighted` is the storage payload used for own votes, extra reward
/// votes, and 2t+1 vote bundles. Both records use the same canonical vote hash.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftVoteRuntimePayload {
    /// Unweighted signed PBFT vote payload for slashing evidence.
    pub slashing: PbftVotePayloadRecord,
    /// Weighted PBFT vote payload for storage.
    pub weighted: PbftVotePayloadRecord,
}

/// Runtime-built 2t+1 vote bundle ready for storage persistence.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftVoteRuntimeBundle {
    /// Threshold family whose vote bundle reached `2t+1`.
    pub kind: TwoTPlusOneVotedBlockType,
    /// PBFT period for the persisted bundle.
    pub period: u64,
    /// PBFT round for the persisted bundle.
    pub round: u64,
    /// PBFT step of the vote that triggered persistence.
    pub step: u64,
    /// Block hash selected by the threshold family.
    pub block_hash: H256,
    /// Number of weighted vote records included in the bundle.
    pub votes_count: usize,
    /// Raw legacy RLP list of weighted vote records.
    pub votes_bundle_rlp: Vec<u8>,
}

/// Runtime-built slashing payload pair for a duplicate-voter conflict.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftVoteRuntimeSlashingPayloads {
    /// Incoming conflicting vote payload.
    pub incoming: PbftVotePayloadRecord,
    /// Existing conflicting vote payload from the runtime sidecar.
    pub conflicting: PbftVotePayloadRecord,
}

/// Runtime replay-cache result for one validation or admission transition.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct PbftVoteRuntimeReplayOutcome {
    /// Whether validation reached a state that should be replay-protected.
    pub should_mark: bool,
    /// Whether the runtime inserted a new replay-cache entry.
    pub inserted: bool,
    /// Whether the replay entry already existed before this transition.
    pub already_present: bool,
}

/// Complete result of one validation-backed vote admission transition.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftVoteRuntimeAdmissionOutcome {
    /// Pre-mutation planner output, including validation and progress facts.
    pub precheck: PbftVoteAdmissionPrecheck,
    /// Replay-cache mutation result for this transition.
    pub replay: PbftVoteRuntimeReplayOutcome,
    /// Terminal execution plan after the runtime applied the verified-vote
    /// mutation, when a mutation was requested.
    pub execution: Option<PbftVoteAdmissionExecution>,
    /// Verified-vote insertion report, when one was applied.
    pub add_outcome: Option<AddVerifiedVoteOutcome>,
    /// Weighted storage record for this vote, when the vote was accepted and
    /// payload construction succeeded.
    pub storage_vote: Option<PbftVotePayloadRecord>,
    /// Weighted 2t+1 vote bundle, when threshold progress requested bundle
    /// persistence and all selected payload sidecars were present.
    pub two_t_plus_one_bundle: Option<PbftVoteRuntimeBundle>,
    /// Unweighted slashing evidence payloads, when a duplicate-voter conflict
    /// was reported and both payloads were available.
    pub slashing_payloads: Option<PbftVoteRuntimeSlashingPayloads>,
}

/// Durable publication status for one transactional admission.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftVoteAdmissionPersistenceStatus {
    /// The transition had no durable vote-progress effects.
    NotRequired,
    /// The complete persistence write committed before runtime publication.
    Applied,
    /// Persistence rejected or could not acquire/operate on storage.
    Rejected,
}

impl PbftVoteAdmissionPersistenceStatus {
    /// Stable bridge code for the publication result.
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::NotRequired => 0,
            Self::Applied => 1,
            Self::Rejected => 2,
        }
    }
}

/// Transactional admission result after optional durable persistence.
///
/// `transition_published` is true only when the runtime mutation is visible
/// and every required storage write committed. Rejected persistence returns
/// the validation/admission diagnostic outcome for reporting, but runtime state
/// has already been restored and downstream effects must not be executed.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftVoteAdmissionTransactionResult {
    pub outcome: PbftVoteRuntimeAdmissionOutcome,
    pub persistence_required: bool,
    pub persistence_status: PbftVoteAdmissionPersistenceStatus,
    pub persistence_applied_writes: u64,
    pub transition_published: bool,
    pub persistence_error_code: String,
}
