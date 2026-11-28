//! PBFT vote admission runtime for Rust-owned vote state and payloads.
//!
//! This module is the stateful companion to the side-effect-free PBFT vote
//! admission and progress planners. It owns the verified-vote index plus the
//! canonical/weighted payload sidecar needed by storage and slashing effects.
//! Bridge composition may enrich validation from FinalChain before entering
//! this runtime; admission compatibility callers can still supply explicit
//! validation facts. The runtime owns deterministic mutation ordering, replay
//! and validator-key caches, and payload bytes derived from admitted votes.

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
    VerifiedVotes, VerifiedVotesCleanupPlan, VerifiedVotesRoundCheckpoint, VotesWithWeight,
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
use bundle_types::{
    PBFT_OPTIMIZED_BUNDLE_EMPTY_REQUEST, PBFT_OPTIMIZED_BUNDLE_MAPPING_MISMATCH,
    PBFT_OPTIMIZED_BUNDLE_MISSING_PAYLOAD, PBFT_OPTIMIZED_BUNDLE_NOT_FOUND,
    PBFT_OPTIMIZED_BUNDLE_PAYLOAD_DECODE_ERROR, PBFT_OPTIMIZED_BUNDLE_PAYLOAD_METADATA_MISMATCH,
    PBFT_OPTIMIZED_BUNDLE_READY,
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
    round: VerifiedVotesRoundCheckpoint,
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

/// Rust-owned PBFT vote admission state.
///
/// The runtime owns deterministic verified-vote metadata and the byte payloads
/// needed after admission. It does not own live C++ `PbftVote` objects, storage
/// handles, network peers, or transaction submission. Its address-keyed VRF
/// cache preserves validator-key lookup behavior for composed validation while
/// keeping FinalChain access outside the runtime lock.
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

/// Native application owner for durable and in-memory PBFT verified-vote state.
///
/// The service restores one [`PbftVoteAdmissionRuntime`] before publication,
/// retains the exact [`Storage`] instance used for that restoration, and shares
/// both through cloneable Rust handles. Every clone observes one mutex-protected
/// runtime; callers must not hold its guard across external C++, network,
/// FinalChain/EVM, signing, or logging work. Storage failures prevent
/// construction, so a published service is always storage-capable.
#[derive(Clone)]
pub struct PbftVerifiedVotesService {
    storage: Arc<Storage>,
    runtime: Arc<Mutex<PbftVoteAdmissionRuntime>>,
}

/// Temporary task-neutral runtime guard returned by
/// `PbftVerifiedVotesService::lock`.
///
/// This escape hatch supports adjacent PBFT workflows while their composition
/// moves native. Dropping the guard releases the single verified-vote lock; it
/// must not cross an external executor boundary.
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

    /// Creates an empty PBFT vote admission runtime with explicit replay-cache
    /// bounds.
    ///
    /// Inputs:
    /// - `replay_max_size`: maximum retained validated vote hashes.
    /// - `replay_delete_step`: number of oldest hashes removed after capacity
    ///   is crossed.
    ///
    /// Outputs:
    /// - Runtime owning verified-vote state, replay protection, threshold
    ///   cache, and retained vote payload sidecars.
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

    /// Returns the address-keyed VRF key cached by composed vote validation.
    ///
    /// The cache intentionally mirrors the legacy `KeyManager` lifetime: a
    /// successfully resolved key is reused for that validator address until
    /// the PBFT vote runtime is recreated.
    #[must_use]
    pub fn validation_vrf_key(&self, voter: [u8; 20]) -> Option<[u8; 32]> {
        self.validation_vrf_keys.get(&voter).copied()
    }

    /// Publishes a successfully resolved validator VRF key for later validation.
    pub fn cache_validation_vrf_key(&mut self, voter: [u8; 20], key: [u8; 32]) {
        self.validation_vrf_keys.insert(voter, key);
    }

    /// Returns immutable access to the Rust verified-vote index.
    #[must_use]
    pub const fn verified_votes(&self) -> &VerifiedVotes {
        &self.verified_votes
    }

    /// Returns mutable access to the Rust verified-vote index.
    pub const fn verified_votes_mut(&mut self) -> &mut VerifiedVotes {
        &mut self.verified_votes
    }
}

#[cfg(test)]
mod tests;
