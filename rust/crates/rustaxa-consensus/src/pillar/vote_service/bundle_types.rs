//! Defines canonical certificate bundle inputs and ordered admission outcomes.

use super::*;

/// Verified vote lookup from live state or durable period data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PillarVotesPayloadLookup {
    pub threshold_met: bool,
    pub block_weight: u64,
    pub selected_weight: u64,
    pub votes: Vec<PillarVoteRecord>,
}

/// Complete result of native bundle prepare, weighting, and apply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PillarVoteBundleWithFinalChainPlan {
    pub prepare_status: u8,
    pub missing_threshold: bool,
    pub status: u8,
    pub block_weight: u64,
    pub selected_weight: u64,
    pub first_bad_vote_hash: [u8; 32],
    pub insert_failed: bool,
    pub insert_failed_vote_hash: [u8; 32],
    pub applied_votes: u64,
}

/// Rust-private weighted bytes used between FinalChain composition and bundle apply.
pub struct PillarVoteWeightedRlpPayload {
    pub vote_rlp: Vec<u8>,
    pub weight: u64,
}

/// Rust-private generation-bound result of inspecting a synced vote bundle.
pub struct PillarVoteWeightedBundlePreparePlan {
    pub status: u8,
    pub can_query_dpos: bool,
    pub inspections: Vec<PillarVoteInspection>,
    pub first_bad_vote_hash: [u8; 32],
    pub expected_block_hash: [u8; 32],
    pub anchor_generation: u64,
    pub has_current_anchor: bool,
    pub current_period: u64,
    pub current_hash: [u8; 32],
}

/// Rust-private input for generation-bound synced-bundle mutation.
pub struct PillarVoteWeightedBundleApplyInput {
    pub votes: Vec<PillarVoteWeightedRlpPayload>,
    pub required_votes_period: u64,
    pub threshold: u64,
    pub anchor_generation: u64,
}

/// Rust-private result of applying a weighted synced bundle.
pub struct PillarVoteBundleApplyPlan {
    pub status: u8,
    pub block_weight: u64,
    pub selected_weight: u64,
    pub first_bad_vote_hash: [u8; 32],
    pub insert_failed: bool,
    pub insert_failed_vote_hash: [u8; 32],
    pub applied_votes: u64,
}

pub(super) struct WeightedRlpBundlePlanWork {
    pub(super) plan: WeightedRlpBundlePlan,
    pub(super) votes_by_hash: HashMap<H256, VerifiedPillarVote>,
}

pub(super) struct WeightedRlpBundlePlan {
    pub(super) status: u8,
    pub(super) accepted_vote_hashes: Vec<H256>,
    pub(super) block_weight: u64,
    pub(super) selected_weight: u64,
    pub(super) first_bad_vote_hash: [u8; 32],
}

pub(super) struct PillarVoteBundleInspectionPlan {
    pub(super) status: u8,
    pub(super) inspections: Vec<PillarVoteInspection>,
    pub(super) first_bad_vote_hash: [u8; 32],
}
