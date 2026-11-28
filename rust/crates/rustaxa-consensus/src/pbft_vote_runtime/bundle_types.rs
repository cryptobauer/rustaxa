//! Defines vote bundle queries, payloads, and status values.

use super::*;

pub(super) const PBFT_OPTIMIZED_BUNDLE_READY: VerifiedVoteOptimizedBundleStatus =
    VerifiedVoteOptimizedBundleStatus::Ready;

pub(super) const PBFT_OPTIMIZED_BUNDLE_NOT_FOUND: VerifiedVoteOptimizedBundleStatus =
    VerifiedVoteOptimizedBundleStatus::NotFound;

pub(super) const PBFT_OPTIMIZED_BUNDLE_EMPTY_REQUEST: VerifiedVoteOptimizedBundleStatus =
    VerifiedVoteOptimizedBundleStatus::EmptyRequest;

pub(super) const PBFT_OPTIMIZED_BUNDLE_MAPPING_MISMATCH: VerifiedVoteOptimizedBundleStatus =
    VerifiedVoteOptimizedBundleStatus::MappingMismatch;

pub(super) const PBFT_OPTIMIZED_BUNDLE_MISSING_PAYLOAD: VerifiedVoteOptimizedBundleStatus =
    VerifiedVoteOptimizedBundleStatus::MissingPayload;

pub(super) const PBFT_OPTIMIZED_BUNDLE_PAYLOAD_DECODE_ERROR: VerifiedVoteOptimizedBundleStatus =
    VerifiedVoteOptimizedBundleStatus::PayloadDecodeError;

pub(super) const PBFT_OPTIMIZED_BUNDLE_PAYLOAD_METADATA_MISMATCH:
    VerifiedVoteOptimizedBundleStatus = VerifiedVoteOptimizedBundleStatus::PayloadMetadataMismatch;

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
/// Outcome of planning or building an optimized verified-vote bundle.
///
/// Every variant is deterministic protocol state, not an infrastructure
/// failure. The bridge projects variants to the stable legacy numeric and
/// error-code pair; lock, storage, and invariant failures remain `Err`.
pub enum VerifiedVoteOptimizedBundleStatus {
    /// A plan or encoded bundle is available.
    Ready = 0,
    /// No matching `2t+1` mapping exists.
    NotFound = 1,
    /// The caller requested no vote hashes.
    EmptyRequest = 2,
    /// Reserved bridge projection for an invalid raw compatibility kind.
    UnsupportedKind = 3,
    /// Requested block coordinates differ from the retained mapping.
    MappingMismatch = 4,
    /// A requested hash is absent from the retained plan.
    HashNotInPlan = 5,
    /// Requested hashes do not preserve retained plan order.
    OrderMismatch = 6,
    /// A retained plan hash has no weighted payload sidecar.
    MissingPayload = 7,
    /// A retained payload could not be decoded for optimized encoding.
    PayloadDecodeError = 8,
    /// A retained payload does not match the requested coordinates.
    PayloadMetadataMismatch = 9,
}

impl VerifiedVoteOptimizedBundleStatus {
    /// Returns the stable CXX numeric projection.
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Returns the stable CXX diagnostic projection.
    pub const fn legacy_error_code(self) -> &'static str {
        match self {
            Self::Ready => "PBFT_OPTIMIZED_VOTE_BUNDLE_READY",
            Self::NotFound => "PBFT_OPTIMIZED_VOTE_BUNDLE_NOT_FOUND",
            Self::EmptyRequest => "PBFT_OPTIMIZED_VOTE_BUNDLE_EMPTY_REQUEST",
            Self::UnsupportedKind => "PBFT_OPTIMIZED_VOTE_BUNDLE_UNSUPPORTED_KIND",
            Self::MappingMismatch => "PBFT_OPTIMIZED_VOTE_BUNDLE_MAPPING_MISMATCH",
            Self::HashNotInPlan => "PBFT_OPTIMIZED_VOTE_BUNDLE_HASH_NOT_IN_PLAN",
            Self::OrderMismatch => "PBFT_OPTIMIZED_VOTE_BUNDLE_ORDER_MISMATCH",
            Self::MissingPayload => "PBFT_OPTIMIZED_VOTE_BUNDLE_MISSING_RETAINED_PAYLOAD",
            Self::PayloadDecodeError => "PBFT_OPTIMIZED_VOTE_BUNDLE_PAYLOAD_DECODE_ERROR",
            Self::PayloadMetadataMismatch => "PBFT_OPTIMIZED_VOTE_BUNDLE_PAYLOAD_METADATA_MISMATCH",
        }
    }
}

#[derive(Debug, Clone, Eq, PartialEq)]
/// Typed plan for one optimized verified-vote bundle family.
///
/// `plan` is absent only when the mapping is not found; its coordinates remain
/// the exact query coordinates. Infrastructure and retained-state invariant
/// failures are returned by the service instead of encoded here.
pub struct PbftOptimizedVoteBundlePlan {
    /// Stable status for this plan query.
    pub status: VerifiedVoteOptimizedBundleStatus,
    /// Bundle family requested in the plan.
    pub kind: TwoTPlusOneVotedBlockType,
    /// Requested PBFT period, retained even when no mapping exists.
    pub period: u64,
    /// Requested PBFT round, retained even when no mapping exists.
    pub round: u64,
    /// Full plan details when this family is available.
    pub plan: Option<PbftOptimizedVoteBundlePlanEntry>,
}

#[derive(Debug, Clone, Eq, PartialEq)]
/// Available optimized-bundle coordinates and canonical vote-hash order.
///
/// Every hash belongs to the mapped bucket in retained insertion order; bundle
/// building accepts only ordered subsequences of this vector.
pub struct PbftOptimizedVoteBundlePlanEntry {
    /// Planned block hash.
    pub block_hash: H256,
    /// Planned period.
    pub period: u64,
    /// Planned round.
    pub round: u64,
    /// Planned step.
    pub step: u64,
    /// Ordered vote hashes for the plan.
    pub vote_hashes: Vec<H256>,
}

#[derive(Debug, Clone, Eq, PartialEq)]
/// One verified vote paired with its required weighted payload sidecar.
///
/// Snapshot construction fails rather than emitting an entry when the retained
/// vote has no matching payload.
pub struct VerifiedVoteStateSnapshotEntry {
    /// Vote metadata retained in the verified-vote runtime.
    pub vote: VerifiedVote,
    /// Weighted vote payload retained alongside `vote` metadata.
    pub weighted_vote: PbftVotePayloadRecord,
}

#[derive(Debug, Clone, Eq, PartialEq)]
/// Coherent verified-vote metadata and payload snapshot from one lock epoch.
///
/// Entries and marker vectors preserve native deterministic ordering; missing
/// retained payloads make the complete snapshot fail.
pub struct VerifiedVotesStateSnapshot {
    /// Every retained vote with matching weighted payload.
    pub votes: Vec<VerifiedVoteStateSnapshotEntry>,
    /// Canonical round markers.
    pub round_markers: Vec<RoundMarkerSnapshot>,
    /// Canonical 2t+1 marker snapshot.
    pub two_t_plus_one: Vec<TwoTPlusOneSnapshotEntry>,
}

#[derive(Debug, Clone, Eq, PartialEq)]
/// One block bucket from a step-level verified-vote payload snapshot.
///
/// `total_weight` is the retained aggregate for `votes`; every hash-resolved
/// payload must exist or the enclosing lookup fails.
pub struct VerifiedStepVotePayloadEntry {
    /// Voted block hash for this payload bucket.
    pub block_hash: H256,
    /// Total retained weight for this bucket.
    pub total_weight: u64,
    /// Retained weighted payloads in canonical order.
    pub votes: Vec<PbftVotePayloadRecord>,
}

#[derive(Debug, Clone, Eq, PartialEq)]
/// Coherent next and next-null optimized-bundle plans for one query.
///
/// Both family plans are derived under one verified-vote lock epoch. Missing
/// mappings are represented by the optional entry inside each family plan.
pub struct PbftNextVotesBundleEgressPlan {
    /// Stable plan status.
    pub status: VerifiedVoteOptimizedBundleStatus,
    /// Period for both returned plans.
    pub period: u64,
    /// Round for both returned plans.
    pub round: u64,
    /// Next-vote 2t+1 plan.
    pub next_votes: PbftOptimizedVoteBundlePlan,
    /// Next-null 2t+1 plan.
    pub next_null_votes: PbftOptimizedVoteBundlePlan,
}

#[derive(Debug, Clone, Eq, PartialEq)]
/// Packet-ready next and next-null bundles built from one runtime epoch.
///
/// An empty family payload means its `2t+1` mapping is absent. Retained-state
/// or encoding failures abort the pair so an executor cannot publish a partial
/// response.
pub struct PbftNextVotesBundleEgressPayloads {
    /// Inner optimized PBFT votes-bundle RLP for next votes.
    pub next_votes_bundle_rlp: Vec<u8>,
    /// Inner optimized PBFT votes-bundle RLP for next-null votes.
    pub next_null_votes_bundle_rlp: Vec<u8>,
}

#[derive(Debug, Clone, Eq, PartialEq)]
/// Deterministic result of validating and encoding an optimized vote bundle.
///
/// Non-ready statuses carry no bundle bytes. Lock and invariant failures remain
/// service errors rather than status variants.
pub struct PbftOptimizedVoteBundleBuildResult {
    /// Stable build status.
    pub status: VerifiedVoteOptimizedBundleStatus,
    /// Verified vote hashes that were requested.
    pub vote_hashes: Vec<H256>,
    /// Optimized vote-bundle payload.
    pub votes_bundle_rlp: Vec<u8>,
}

#[derive(Debug, Clone, Eq, PartialEq)]
/// Typed request to build an optimized bundle from retained vote hashes.
///
/// Hashes must be non-empty, match the mapped coordinates, and form an ordered
/// subsequence of the retained plan.
pub struct PbftOptimizedVoteBundleBuildRequest {
    /// Target bundle family.
    pub kind: TwoTPlusOneVotedBlockType,
    /// Target block hash.
    pub block_hash: H256,
    /// Target period.
    pub period: u64,
    /// Target round.
    pub round: u64,
    /// Target step.
    pub step: u64,
    /// Vote hashes in caller order.
    pub vote_hashes: Vec<H256>,
}

/// Native identity for a latest-round `2t+1` bundle persistence request.
///
/// The native runtime resolves the authoritative ordered weighted payloads
/// from its retained mapping. Callers cannot supply or materialize bundle
/// bytes across the service boundary.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftVerifiedVoteProgressBundle {
    /// Domain bundle family.
    pub kind: TwoTPlusOneVotedBlockType,
    /// PBFT period represented by the bundle.
    pub period: u64,
    /// PBFT round represented by the bundle.
    pub round: u64,
    /// PBFT step that triggered persistence.
    pub step: u64,
    /// Block selected by the threshold family.
    pub block_hash: H256,
}

/// Native direct persistence request for PBFT vote-progress effects.
///
/// Either field may be absent. When present, both writes commit through the
/// existing Rust storage transaction while the verified-vote runtime lock
/// serializes the operation with admission persistence.
#[derive(Debug, Clone, Eq, PartialEq, Default)]
pub struct PbftVerifiedVoteProgressPersistenceWrite {
    /// Optional accepted stale cert vote stored for reward selection, selected
    /// from the runtime's retained weighted payloads by canonical vote hash.
    pub extra_reward_vote_hash: Option<H256>,
    /// Optional latest-round `2t+1` bundle replacement.
    pub two_t_plus_one_bundle: Option<PbftVerifiedVoteProgressBundle>,
}

#[derive(Debug, Clone, Eq, PartialEq)]
/// Mapped `2t+1` block coordinates with every retained weighted payload.
///
/// The service returns `None` for a missing mapping and fails if a present
/// mapping cannot resolve its complete payload set.
pub struct VerifiedVotesTwoTPlusOneVotePayloads {
    /// Target mapped voted block.
    pub block_hash: H256,
    /// Target mapped step.
    pub step: u64,
    /// Ordered retained vote payloads.
    pub votes: Vec<PbftVotePayloadRecord>,
}

#[derive(Debug, Clone, Eq, PartialEq)]
/// Typed block and step returned by a `2t+1` mapping lookup.
///
/// Missing mappings are represented by `Option` at the service boundary.
pub struct VerifiedVotesTwoTPlusOneVotedBlock {
    /// Voted block.
    pub block_hash: H256,
    /// Source step.
    pub step: u64,
}
