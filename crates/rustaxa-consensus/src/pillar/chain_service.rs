//! Native pillar-chain application ownership.
//!
//! This module owns the complete lifetime and synchronization topology for the
//! Rust pillar runtime: shared storage, startup restoration, pillar votes, the
//! canonical current-anchor snapshot, one-time vote/finalization preparation
//! registries, the outer serialization lock, and monotonic bootstrap readiness.
//! It has no CXX dependency. Task-oriented methods own storage, anchor, vote,
//! bundle, lookup, and finalization behavior. The raw state and its guard are
//! crate-private implementation details; bridge callers use only service tasks.

use crate::PbftServiceReadiness;
use crate::pillar::chain::{
    PillarBlockCreationFact, PillarBlockCreationPlan, PillarBlockLinkageFact,
    PillarBlockLinkagePlan, PillarCurrentAnchor, PillarCurrentAnchorDecisionPlan,
    PillarCurrentAnchorDecisionRequest, PillarValidatorVoteCount, PillarValidatorVoteCountChange,
    load_current_pillar_block_data_storage, load_latest_pillar_block_storage,
    load_own_pillar_block_vote_storage, load_pillar_period_data_storage,
    plan_pillar_block_creation, plan_pillar_block_linkage, plan_pillar_consensus_threshold,
    plan_pillar_current_anchor_decision, plan_pillar_vote_count_changes,
    save_current_pillar_block_data_storage, save_own_pillar_block_vote_storage,
};
use crate::pillar::votes::PillarVotes;
use anyhow::{Context, Result, anyhow, bail, ensure};
use ethereum_types::{H160, H256};
use rustaxa_storage::Storage;
use rustaxa_types::pillar::{CurrentPillarBlockDataDb, PillarBlock};
use std::collections::{BTreeMap, HashMap};
use std::ops::{Deref, DerefMut};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};

/// Maximum unresolved pillar-finalization preparations retained by one service.
pub const MAX_PILLAR_BLOCK_FINALIZATION_PREPARATIONS: usize = 16;

mod anchor_publication;
mod block_planning;
mod bootstrap;

pub use block_planning::{
    PillarBlockCreationRequest, PillarBlockCreationWithVoteCountsPlan, PillarBlockLinkageRequest,
};
#[cfg(test)]
use bootstrap::decode_pillar_chain_snapshot;
pub use bootstrap::{PillarChainStartupBootstrap, PillarCurrentAnchorDecisionResult};

/// Runtime-internal one-time preparation state for one canonical pillar vote.
///
/// The record binds canonical vote bytes and all relevance inputs to one anchor
/// generation. Trusted records are reserved for locally generated or
/// restart-restored votes; external records must be revalidated before apply.
#[derive(Debug, Clone)]
pub(crate) struct SingleVotePreparation {
    pub(crate) vote_rlp: Vec<u8>,
    pub(crate) anchor_generation: u64,
    pub(crate) period: u64,
    pub(crate) block_hash: H256,
    pub(crate) voter: H160,
    pub(crate) needs_threshold: bool,
    pub(crate) current_anchor: Option<PillarCurrentAnchor>,
    pub(crate) first_pillar_block_period: u64,
    pub(crate) pillar_blocks_interval: u64,
    pub(crate) trusted_local_or_restore: bool,
}

/// Pending single-vote preparations keyed by canonical vote hash.
///
/// Callers remove a record before applying it, making successful and rejected
/// applies one-shot. Bridge adapter code currently owns the detailed vote DTO
/// conversion while this registry and its lock are native.
#[derive(Debug, Default)]
pub(crate) struct SingleVotePreparationRegistry {
    pub(crate) entries: BTreeMap<H256, SingleVotePreparation>,
}

/// One-time prepared payload used to acknowledge pillar-block finalization.
///
/// The token registry retains this payload until storage contains the exact
/// canonical block bytes. A failed or mismatched durable lookup therefore
/// leaves the token available for a safe retry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PillarBlockFinalizationPreparation {
    pub(crate) anchor_generation: u64,
    pub(crate) prepared_pillar_block_period: u64,
    pub(crate) prepared_pillar_block_rlp: Vec<u8>,
    pub(crate) matching_vote_cleanup_min_period: u64,
    pub(crate) should_emit: bool,
}

/// Runtime-owned canonical pillar-chain snapshot.
///
/// `generation` is process-local and starts at zero after restoration. Every
/// successfully persisted current-anchor replacement increments it exactly
/// once. Canonical bytes are retained for hashing, persistence parity, and
/// temporary public C++ materialization.
#[derive(Debug, Clone)]
pub(crate) struct PillarChainStateSnapshot {
    pub(crate) anchor: Option<PillarCurrentAnchor>,
    current_data_rlp: Vec<u8>,
    pub(crate) current_block_rlp: Vec<u8>,
    pub(crate) latest_finalized_block: Option<PillarBlock>,
    pub(crate) latest_finalized_block_rlp: Vec<u8>,
    pub(crate) generation: u64,
}

/// Native mutable state protected by [`PillarChainService`]'s outer mutex.
///
/// Fields are visible only to the native pillar service modules that implement
/// task-oriented operations. No raw state or guard crosses the crate boundary.
pub(crate) struct PillarChainState {
    pub(crate) storage: Arc<Storage>,
    pub(crate) votes: PillarVotes,
    pub(crate) current_anchor: RwLock<PillarChainStateSnapshot>,
    pub(crate) single_vote_preparations: Mutex<SingleVotePreparationRegistry>,
    pub(crate) pillar_block_finalization_preparations:
        Mutex<HashMap<u64, PillarBlockFinalizationPreparation>>,
    next_pillar_block_finalization_preparation_token: u64,
}

/// Cloneable CXX-free owner of the pillar runtime.
///
/// Clones share one outer mutex and one readiness flag. `restore` validates all
/// persisted anchor bytes before publishing the service and normalizes restored
/// vote retention against the latest finalized period. Pending services reject
/// ready-required locks with `PBFT_SERVICE_PILLAR_UNAVAILABLE`.
#[derive(Clone)]
pub struct PillarChainService {
    state: Arc<Mutex<PillarChainState>>,
    readiness: PbftServiceReadiness,
}

/// Native state guard used by pillar task implementations and characterization.
///
/// The guard proves the outer mutex is owned by `rustaxa-consensus`. It must
/// never survive an external executor call, and production bridge code uses
/// task-oriented service APIs instead.
pub(crate) struct PillarChainGuard<'a> {
    guard: MutexGuard<'a, PillarChainState>,
}

impl Deref for PillarChainGuard<'_> {
    type Target = PillarChainState;

    fn deref(&self) -> &Self::Target {
        &self.guard
    }
}

impl DerefMut for PillarChainGuard<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.guard
    }
}

impl PillarChainState {
    /// Returns the current process-local anchor generation.
    pub(crate) fn anchor_generation(&self) -> Result<u64> {
        Ok(self
            .current_anchor
            .read()
            .map_err(|_| anyhow!("current pillar anchor lock poisoned"))?
            .generation)
    }

    /// Retains or reuses a generation-bound finalization preparation token.
    ///
    /// Identical canonical period/bytes at the same generation reuse their
    /// existing token. Stale-generation entries are removed first; when the
    /// bounded registry is full, the lowest token is evicted. Preserving legacy
    /// ordering, sequence overflow is checked after that cleanup and may
    /// therefore leave stale-entry pruning or one eviction applied.
    pub(crate) fn retain_finalization_preparation(
        &mut self,
        preparation: PillarBlockFinalizationPreparation,
    ) -> Result<u64> {
        let mut preparations = self
            .pillar_block_finalization_preparations
            .lock()
            .map_err(|_| anyhow!("pillar block finalization preparation lock poisoned"))?;
        preparations
            .retain(|_, retained| retained.anchor_generation == preparation.anchor_generation);
        if let Some((token, _)) = preparations.iter().find(|(_, retained)| {
            retained.anchor_generation == preparation.anchor_generation
                && retained.prepared_pillar_block_period == preparation.prepared_pillar_block_period
                && retained.prepared_pillar_block_rlp == preparation.prepared_pillar_block_rlp
        }) {
            return Ok(*token);
        }
        if preparations.len() >= MAX_PILLAR_BLOCK_FINALIZATION_PREPARATIONS {
            let oldest = preparations
                .keys()
                .min()
                .copied()
                .ok_or_else(|| anyhow!("PILLAR_BLOCK_FINALIZATION_PREPARATION_CAP_EMPTY"))?;
            preparations.remove(&oldest);
        }
        let token = self
            .next_pillar_block_finalization_preparation_token
            .checked_add(1)
            .ok_or_else(|| anyhow!("PILLAR_BLOCK_FINALIZATION_TOKEN_SEQUENCE_OVERFLOW"))?;
        self.next_pillar_block_finalization_preparation_token = token;
        preparations.insert(token, preparation);
        Ok(token)
    }
}

impl PillarChainService {
    /// Samples the ready current-anchor generation before an external query.
    ///
    /// Callers must not retain a state guard across that query and must pass the
    /// returned generation to [`Self::plan_block_creation_for_generation`].
    pub fn sample_anchor_generation(&self) -> Result<u64> {
        self.lock(true)?.anchor_generation()
    }

    /// Returns canonical latest-finalized block bytes for compatibility queries.
    ///
    /// Live readiness is required. Missing finalized state returns an empty
    /// vector, and the bytes are cloned directly from the validated snapshot.
    pub fn latest_finalized_block_rlp(&self) -> Result<Vec<u8>> {
        let state = self.lock(true)?;
        Ok(state
            .current_anchor
            .read()
            .map_err(|_| anyhow!("current pillar anchor lock poisoned"))?
            .latest_finalized_block_rlp
            .clone())
    }

    /// Returns canonical current pillar-block bytes for compatibility
    /// materialization without consulting a C++ sidecar.
    pub fn current_block_rlp(&self) -> Result<Vec<u8>> {
        let state = self.lock(true)?;
        Ok(state
            .current_anchor
            .read()
            .map_err(|_| anyhow!("current pillar anchor lock poisoned"))?
            .current_block_rlp
            .clone())
    }

    /// Borrows the outer serialized state for native pillar task composition.
    ///
    /// Callers must drop the returned guard before FinalChain or C++ calls.
    /// `require_ready` rejects live work until bootstrap completion, while
    /// startup restoration may explicitly lock the pending service.
    pub(crate) fn lock(&self, require_ready: bool) -> Result<PillarChainGuard<'_>> {
        if require_ready && !self.readiness.is_ready() {
            bail!("PBFT_SERVICE_PILLAR_UNAVAILABLE");
        }
        Ok(PillarChainGuard {
            guard: self
                .state
                .lock()
                .map_err(|_| anyhow!("PBFT service pillar lock poisoned"))?,
        })
    }
}

#[cfg(test)]
mod tests;
