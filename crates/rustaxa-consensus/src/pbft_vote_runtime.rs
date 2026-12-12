//! Coordinates vote insertion, replay checks and retention of the signed bytes used for
//! storage, gossip and double-voting proofs.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use anyhow::{Context, Result, anyhow, ensure};
use ethereum_types::H256;
use rlp::Rlp;
use rustaxa_storage::{Column, ExtraRewardVotesGuard, Storage, StoredFinalizedRewardVoteCursor};
use rustaxa_types::codec::rlp::pbft::SignedPbftBlockRlp;
use rustaxa_types::pbft::PbftBlockLink;

use crate::pbft_finalize::apply_pbft_reward_votes_reset_storage_locked;
use crate::pbft_finalize::{
    PbftFinalizationStorageWriteStage, PbftFinalizedPeriodApplyResult,
    PbftRewardVotesResetStorageRequest,
};
use crate::pbft_reward_votes::{
    PbftRewardVoteRoundCandidate, PbftRewardVoteSelectionFact, PbftRewardVoteSelectionPlan,
    PbftRewardVotesStatus, plan_pbft_reward_votes,
};
use crate::pbft_thresholds::{
    PbftTwoTPlusOneThresholdFact, PbftTwoTPlusOneThresholdPlan, PbftTwoTPlusOneThresholdRuntime,
};
use crate::pbft_vote_admission::{
    PbftVoteAdmissionExecution, PbftVoteAdmissionPrecheck, PbftVoteAdmissionSession,
};
use crate::pbft_vote_event::PbftVoteEventFactFlags;
use crate::pbft_vote_payload::{
    PbftVotePayloadRecord, build_optimized_pbft_vote_bundle, build_slashing_pbft_vote_payload,
    build_weighted_pbft_vote_bundle, build_weighted_pbft_vote_payload,
};
use crate::pbft_vote_progress::PbftVoteProgressContext;
use crate::pbft_vote_progress::PbftVoteProgressIntent;
use crate::pbft_vote_storage::{
    PbftLocalVotePersistenceWrite, PbftTwoTPlusOneVoteBundle, PbftVotePersistenceResult,
    PbftVotePersistenceStatus, PbftVoteProgressPersistenceWrite, PbftVoteStorageRecord,
    clear_own_verified_votes, persist_pbft_vote_progress, save_own_verified_vote,
};
use crate::pbft_vote_validation::{
    PbftCanonicalVoteInspection, PbftCanonicalVoteInspectionStatus, PbftCanonicalVoteValidation,
    PbftVoteReplayCache, PbftVoteReplayCheckpoint, inspect_canonical_pbft_vote,
};
use crate::verified_votes::{
    AddVerifiedVoteOutcome, DetermineNewRoundOutcome as ConsensusDetermineNewRoundOutcome,
    RoundMarkerSnapshot, TwoTPlusOneSnapshotEntry, TwoTPlusOneVotedBlockType, VerifiedVote,
    VerifiedVoteCheckpoint, VerifiedVotes, VerifiedVotesCleanupPlan, VotesWithWeight,
};

mod admission;
mod admission_result;
mod bundle_egress;
mod bundle_types;
mod payloads;
mod restore;
mod reward_cursor;
mod reward_service;
mod reward_types;
mod service;

pub use admission_result::{
    PbftVoteAdmissionPersistenceStatus, PbftVoteAdmissionTransactionResult,
    PbftVoteRuntimeAdmissionOutcome, PbftVoteRuntimeBundle, PbftVoteRuntimePayload,
    PbftVoteRuntimeReplayOutcome, PbftVoteRuntimeSlashingPayloads,
};
pub use bundle_types::{
    PbftNextVotesBundleEgressPayloads, PbftNextVotesBundleEgressPlan,
    PbftOptimizedVoteBundleBuildRequest, PbftOptimizedVoteBundleBuildResult,
    PbftOptimizedVoteBundlePlan, PbftOptimizedVoteBundlePlanEntry, PbftVerifiedVoteProgressBundle,
    PbftVerifiedVoteProgressPersistenceWrite, VerifiedStepVotePayloadEntry,
    VerifiedVoteOptimizedBundleStatus, VerifiedVoteStateSnapshotEntry, VerifiedVotesStateSnapshot,
    VerifiedVotesTwoTPlusOneVotePayloads, VerifiedVotesTwoTPlusOneVotedBlock,
};
use restore::validate_own_vote_storage_record;
pub use reward_types::{
    PbftRewardVotePayloadSelection, RewardVoteCursor, RewardVoteCursorCommitRequest,
    RewardVoteCursorCommitResult, RewardVoteCursorCommitStatus, RewardVoteCursorSnapshot,
    RewardVotePayloadSnapshot, RewardVoteResetApplyRequest, RewardVoteResetPrepareRequest,
};

struct PbftVoteAdmissionCheckpoint {
    replay: Option<PbftVoteReplayCheckpoint>,
    vote: VerifiedVoteCheckpoint,
    vote_hash: H256,
    previous_payload: Option<PbftVoteRuntimePayload>,
}

/// Exact, side-effect-free cleanup plan for verified votes and payloads.
///
/// The plan is captured while the runtime is locked, then applied only after
/// sibling proposed-block storage deletion commits. Application performs only
/// direct map removals and cannot fail.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftVoteRuntimeCleanupPlan {
    verified_votes: VerifiedVotesCleanupPlan,
    stale_payload_hashes: Vec<H256>,
}

impl PbftVoteRuntimeCleanupPlan {
    /// First period retained after cleanup.
    pub const fn first_period_to_keep(&self) -> u64 {
        self.verified_votes.first_period_to_keep()
    }

    /// Number of verified-vote period maps removed.
    pub fn periods_removed(&self) -> u64 {
        self.verified_votes.periods_removed()
    }

    /// Number of verified votes removed.
    pub fn votes_removed(&self) -> u64 {
        self.verified_votes.votes_removed()
    }

    /// Number of retained payload sidecars removed.
    pub fn payloads_removed(&self) -> u64 {
        self.stale_payload_hashes.len() as u64
    }
}

/// Keeps verified vote metadata and signed payloads together for admission, reward
/// selection and gossip. FinalChain lookups run outside the vote lock.
#[derive(Debug, Clone)]
pub struct PbftVoteAdmissionRuntime {
    verified_votes: VerifiedVotes,
    replay_cache: PbftVoteReplayCache,
    threshold_runtime: PbftTwoTPlusOneThresholdRuntime,
    payloads: BTreeMap<H256, PbftVoteRuntimePayload>,
    reward_vote_cursor: Option<RewardVoteCursor>,
    reward_vote_cursor_reset_generation: u64,
    validation_vrf_keys: BTreeMap<[u8; 20], [u8; 32]>,
}

/// Clones share the restored vote runtime and storage handle. Release the runtime lock
/// before external queries, signing and network operations.
#[derive(Clone)]
pub struct PbftVerifiedVotesService {
    storage: Arc<Storage>,
    runtime: Arc<Mutex<PbftVoteAdmissionRuntime>>,
}

/// Holds the verified vote lock across related operations. Release the guard before calling
/// external services.
pub type PbftVerifiedVotesServiceGuard<'a> = MutexGuard<'a, PbftVoteAdmissionRuntime>;

impl Default for PbftVoteAdmissionRuntime {
    fn default() -> Self {
        Self::new_with_replay_cache(1_000_000, 1_000)
    }
}

impl PbftVoteAdmissionRuntime {
    /// Creates an empty PBFT vote admission runtime.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// When the replay cache exceeds `replay_max_size`, it removes up to
    /// `replay_delete_step` of the oldest hashes.
    #[must_use]
    pub fn new_with_replay_cache(replay_max_size: usize, replay_delete_step: usize) -> Self {
        Self {
            verified_votes: VerifiedVotes::new(),
            replay_cache: PbftVoteReplayCache::new(replay_max_size, replay_delete_step),
            threshold_runtime: PbftTwoTPlusOneThresholdRuntime::new(),
            payloads: BTreeMap::new(),
            reward_vote_cursor: None,
            reward_vote_cursor_reset_generation: 0,
            validation_vrf_keys: BTreeMap::new(),
        }
    }

    /// Looks up a cached VRF key by address. Strict ingress bypasses this cache.
    #[must_use]
    pub fn validation_vrf_key(&self, voter: [u8; 20]) -> Option<[u8; 32]> {
        self.validation_vrf_keys.get(&voter).copied()
    }

    /// Publishes a successfully resolved validator VRF key for later validation.
    pub fn cache_validation_vrf_key(&mut self, voter: [u8; 20], key: [u8; 32]) {
        self.validation_vrf_keys.insert(voter, key);
    }

    /// Returns immutable access to the verified-vote index.
    #[must_use]
    pub const fn verified_votes(&self) -> &VerifiedVotes {
        &self.verified_votes
    }

    /// Returns mutable access to the verified-vote index.
    pub const fn verified_votes_mut(&mut self) -> &mut VerifiedVotes {
        &mut self.verified_votes
    }
}

#[cfg(test)]
mod tests;
