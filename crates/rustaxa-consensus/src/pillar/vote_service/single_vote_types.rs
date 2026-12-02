//! Defines signed vote admission facts, prepare results, and apply reports.

/// Canonical vote inspection facts recovered from one signed RLP payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PillarVoteInspection {
    pub status: u8,
    pub period: u64,
    pub block_hash: [u8; 32],
    pub vote_hash: [u8; 32],
    pub voter: [u8; 20],
    pub signature_valid: bool,
}

/// Canonical bytes for one vote in an ordered bundle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PillarVoteRlpPayload {
    pub vote_rlp: Vec<u8>,
}

/// Immutable pillar schedule used for checked network admission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PillarVoteSingleAdmissionContext {
    pub first_pillar_block_period: u64,
    pub pillar_blocks_interval: u64,
}

/// Immutable pillar schedule used for runtime relevance checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PillarVoteRuntimeRelevanceContext {
    pub first_pillar_block_period: u64,
    pub pillar_blocks_interval: u64,
}

/// Public identity/status view of a generation-bound vote preparation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PillarVoteSingleAdmissionValidationPlan {
    pub status: u8,
    pub period: u64,
    pub vote_hash: [u8; 32],
    pub voter: [u8; 20],
}

/// Complete result of native prepare, FinalChain weighting, and vote apply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PillarVoteSingleAdmissionWithFinalChainPlan {
    pub status: u8,
    pub accepted: bool,
    pub duplicate: bool,
    pub conflict_found: bool,
    pub conflicting_vote_hash: [u8; 32],
    pub block_weight: u64,
    pub validator_vote_count: u64,
    pub period: u64,
    pub vote_hash: [u8; 32],
    pub voter: [u8; 20],
}

/// Canonical retained vote payload returned to an edge adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PillarVoteRecord {
    pub vote_hash: [u8; 32],
    pub weight: u64,
    pub vote_rlp: Vec<u8>,
}

/// Compatibility threshold lookup derived from a native FinalChain snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PillarConsensusThresholdLookup {
    pub available: bool,
    pub threshold: u64,
    pub error_code: String,
}

/// Stable relevance result for one runtime-owned vote lookup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PillarVoteRelevancePlan {
    pub status: u8,
    pub is_relevant: bool,
}

/// Rust-private facts used to consume one retained single-vote preparation.
pub struct PillarVoteSingleAdmissionApplyInput {
    pub vote_hash: [u8; 32],
    pub validator_vote_count: u64,
    /// Whether the external FinalChain snapshot supplied its canonical total.
    pub has_total_eligible_vote_count: bool,
    /// Total eligible DPoS votes; Rust derives the strict-majority threshold.
    pub total_eligible_vote_count: u64,
}

/// Rust-private result of applying one retained single-vote preparation.
pub struct PillarVoteSingleAdmissionApplyPlan {
    pub status: u8,
    pub accepted: bool,
    pub duplicate: bool,
    pub conflict_found: bool,
    pub conflicting_vote_hash: [u8; 32],
    pub block_weight: u64,
}

/// Rust-private generation-bound preparation retained across unlocked FinalChain reads.
pub struct PillarVoteSingleAdmissionPreparePlan {
    pub status: u8,
    pub can_query_dpos: bool,
    pub needs_threshold: bool,
    pub period: u64,
    pub block_hash: [u8; 32],
    pub vote_hash: [u8; 32],
    pub voter: [u8; 20],
    pub anchor_generation: u64,
    pub has_current_anchor: bool,
    pub current_period: u64,
    pub current_hash: [u8; 32],
}
