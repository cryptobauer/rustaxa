//! Deterministic DAG graph state, proposal policy, and block verification.
//!
//! The graph tracks canonical block hashes and reference metadata. Storage
//! helpers resolve durable inputs and prepare publication effects for the service.

use anyhow::{Context, Result, bail, ensure};
use ethereum_types::H256;
use rlp::{Rlp, RlpStream};
use rustaxa_storage::{StatusField, Storage};
use rustaxa_types::codec::rlp::dag::DagBlockRlp;
use rustaxa_types::codec::rlp::pbft::SignedPbftBlockRlp;
use rustaxa_types::dag::DagBlock;
use rustaxa_types::pbft::PbftBlockLink;
use rustaxa_vdf::sortition::{self, LegacySortitionParams};
use rustaxa_vdf::vdf::{Solution as VdfSolution, WesolowskiVdf};
use rustaxa_vdf::verifier::WesolowskiVerifier;
use rustaxa_vdf::{vdf_sortition, vrf};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt::Write;
use tiny_keccak::{Hasher, Keccak};

mod block_admission;
mod block_storage;
mod finalization_storage;
mod graph;
mod proposal_block;
mod proposer_attempt;
mod proposer_eligibility;
mod proposer_policy;
mod references;
mod sortition_proof;
mod state_finalization;
mod state_views;
mod sync_payload;

pub use block_admission::{
    DagAddBlockEffectInput, DagAddBlockEffectPlan, DagDposAuthorizationFacts,
    DagVerifyAuthorization, DagVerifyAuthorizationInput, DagVerifyGas, DagVerifyGasInput,
    DagVerifyVdfDposDecision, DagVerifyVdfDposFacts, DagVerifyVdfPrepare, DagVerifyVdfPrepareInput,
    decide_dag_verify_vdf_dpos_authorization, plan_dag_add_block_effects, prepare_dag_verify_vdf,
    validate_dag_verify_authorization, validate_dag_verify_gas,
};
pub use block_storage::{
    DagBlockPeriodStorageLookup, DagBlockStorageLookup, DagHashStorageLookup,
    DagPeriodStorageLookup, DagPersistenceCounters, construct_dag_vdf_message_from_block_rlp,
    dag_block_exists_in_storage, dag_block_period_from_storage, dag_block_transaction_hashes,
    dag_manager_block_from_rlp, dag_persistence_counters_from_storage,
    ensure_proposal_period_mapping, load_dag_block_from_storage, period_block_hash_from_storage,
    proposal_period_for_level_from_storage, save_dag_block_to_storage,
};
pub(crate) use finalization_storage::collect_finalization_cleanup_for_batch;
pub use finalization_storage::{
    DagExpiredTransactionCleanupPlan, DagExpiredTransactionCleanupStoragePayload,
    DagExpiredTransactionFact, DagFinalizedCounterUpdate,
    DagManagerFinalizationCleanupStoragePayload, apply_finalization_cleanup_from_storage,
    collect_expired_transaction_cleanup_from_storage, collect_finalization_cleanup_from_storage,
    plan_expired_transaction_cleanup,
};
pub use graph::DagGraph;
pub use proposal_block::{
    DagProposerBlockConstructionInput, DagProposerBlockConstructionPlan,
    DagProposerBlockIntentInput, DagProposerSignedBlockIntent, DagProposerSignedBlockIntentInput,
    DagProposerStorageBlockConstructionInput, DagProposerStorageTipSelectionInput,
    DagProposerTipCandidate, DagProposerTipSelection, DagProposerUnsignedBlockIntent, DagTipGas,
    finalize_dag_proposer_signed_block_intent, plan_dag_proposer_block_construction,
    plan_dag_proposer_block_construction_from_storage, plan_dag_proposer_block_intent,
    plan_dag_proposer_tip_selection, plan_dag_proposer_tip_selection_from_storage,
};
use proposal_block::{exceeds_pbft_dag_count, keccak256};
#[cfg(test)]
use proposer_attempt::DagProposerAttemptInput;
pub use proposer_attempt::{
    DagProposerAttemptPlan, DagProposerAttemptPreparationInput,
    DagProposerAttemptVrfCompletionInput, DagProposerEligibilityDecision,
    DagProposerPostVdfAttemptInput, DagProposerPostVdfAttemptPlan, DagProposerPreVdfAttemptInput,
    DagProposerPreVdfAttemptPlan,
};
#[cfg(test)]
use proposer_eligibility::plan_dag_proposer_attempt;
pub use proposer_eligibility::{
    complete_dag_proposer_attempt_vrf, plan_dag_proposer_post_vdf_attempt,
    plan_dag_proposer_pre_vdf_attempt, prepare_dag_proposer_attempt,
};
pub use proposer_policy::{
    DAG_PROPOSER_ACTION_CONTINUE, DAG_PROPOSER_ACTION_RETRY_LATER, DAG_PROPOSER_ACTION_SKIP,
    DAG_PROPOSER_REASON_ADD_BLOCK_EXPIRED, DAG_PROPOSER_REASON_ADD_BLOCK_MISSING_REFERENCES,
    DAG_PROPOSER_REASON_ADD_BLOCK_REJECTED, DAG_PROPOSER_REASON_DPOS_UNAVAILABLE,
    DAG_PROPOSER_REASON_FINALIZED_PERIOD_NOT_READY,
    DAG_PROPOSER_REASON_LOW_DIFFICULTY_DAG_PRESSURE, DAG_PROPOSER_REASON_MISSING_PROPOSAL_PERIOD,
    DAG_PROPOSER_REASON_MISSING_VDF_INPUT, DAG_PROPOSER_REASON_MISSING_VRF_KEY,
    DAG_PROPOSER_REASON_NON_FINALIZED_DAG_LIMIT,
    DAG_PROPOSER_REASON_NON_FINALIZED_TRANSACTION_LIMIT, DAG_PROPOSER_REASON_NOT_ELIGIBLE,
    DAG_PROPOSER_REASON_OK, DAG_PROPOSER_REASON_PACKED_TRANSACTIONS_EMPTY,
    DAG_PROPOSER_REASON_SIGNING_FAILED, DAG_PROPOSER_REASON_STALE_OBSERVATION,
    DAG_PROPOSER_REASON_STALE_VDF_RESET, DAG_PROPOSER_REASON_STALE_VDF_RETRY,
    DAG_PROPOSER_REASON_TRANSACTION_PACK_THROTTLED, DAG_PROPOSER_REASON_TRANSACTION_POOL_EMPTY,
    DAG_PROPOSER_REASON_VRF_KEY_MISMATCH, DAG_PROPOSER_REASON_WORKER_NO_BLOCK_PROPOSED,
    DAG_PROPOSER_REASON_WORKER_PACKET_QUEUE_OVER_LIMIT, DAG_PROPOSER_REASON_WORKER_PBFT_SYNCING,
    DAG_PROPOSER_REASON_ZERO_DENOMINATOR, DAG_PROPOSER_STALE_PROOF_SLEEP_MS,
    DAG_PROPOSER_VDF_POLL_INTERVAL_MS, DAG_PROPOSER_WORKER_RETRY_DELAY_MS,
    DagProposerPostPackInput, DagProposerPostPackPlan, DagProposerRetryResetInput,
    DagProposerRetryResetPlan, DagProposerStaleProofInput, DagProposerStaleProofPlan,
    DagProposerVdfWaitInput, DagProposerVdfWaitPlan, DagProposerWorkerCommand,
    DagProposerWorkerCommandInput, plan_dag_proposer_post_pack, plan_dag_proposer_retry_reset,
    plan_dag_proposer_stale_proof, plan_dag_proposer_vdf_wait, plan_dag_proposer_worker_command,
};
pub use references::{
    DAG_BLOCK_MAX_TIPS, DAG_VERIFY_DPOS_STATUS_ELIGIBLE, DAG_VERIFY_DPOS_STATUS_NOT_CHECKED,
    DAG_VERIFY_DPOS_STATUS_NOT_ELIGIBLE, DAG_VERIFY_DPOS_STATUS_SNAPSHOT_UNAVAILABLE,
    DAG_VERIFY_REASON_CONTINUE, DAG_VERIFY_REASON_FUTURE_DPOS_SNAPSHOT,
    DAG_VERIFY_REASON_INVALID_VDF, DAG_VERIFY_REASON_MISSING_VRF_KEY,
    DAG_VERIFY_REASON_NOT_ELIGIBLE, DAG_VERIFY_REJECT_ADD_BLOCK_METADATA,
    DAG_VERIFY_REJECT_AHEAD_BLOCK, DAG_VERIFY_REJECT_BLOCK_TOO_BIG,
    DAG_VERIFY_REJECT_EXPIRED_BLOCK, DAG_VERIFY_REJECT_FAILED_TIPS_VERIFICATION,
    DAG_VERIFY_REJECT_FAILED_VDF_VERIFICATION, DAG_VERIFY_REJECT_FUTURE_BLOCK,
    DAG_VERIFY_REJECT_INCORRECT_TRANSACTIONS_ESTIMATION, DAG_VERIFY_REJECT_MISSING_TIP,
    DAG_VERIFY_REJECT_MISSING_TRANSACTION, DAG_VERIFY_REJECT_NOT_ELIGIBLE,
    DAG_VERIFY_VDF_STATUS_INVALID, DAG_VERIFY_VDF_STATUS_NOT_CHECKED, DAG_VERIFY_VDF_STATUS_VALID,
    DagFrontier, DagPivotTipsValidation, DagProposerFrontierFacts, DagReferenceMetadata,
    DagTransactionQueryPlan, DagVerifyPrecheck, DagVerifyPrecheckInput,
    DagVerifyPrecheckStorageInput, DagVerifyTransactionAvailability,
    DagVerifyTransactionAvailabilityInput, derive_frontier, plan_dag_verify_transaction_query,
    plan_non_finalized_transaction_query, validate_dag_verify_precheck,
    validate_dag_verify_transaction_availability, validate_pivot_tips_metadata,
    verify_precheck_from_storage,
};
#[cfg(test)]
use sortition_proof::LEGACY_VDF_MODULUS_ASCII_HEX;
use sortition_proof::decode_vdf_sortition_payload;
pub use sortition_proof::{
    DagVdfSortitionBlockInput, DagVdfSortitionInput, DagVdfSortitionPayload,
    DagVdfSortitionVerification, construct_dag_vdf_message, construct_dag_vrf_input,
    extract_dag_vdf_vrf_proof, verify_dag_vdf_sortition, verify_dag_vdf_sortition_from_block,
};
pub use sync_payload::{
    DagNonFinalizedSyncStoragePayload, DagSyncBlockRlp, DagTransactionStorageLookup,
    collect_non_finalized_sync_payload_from_storage,
};

/// Immutable block metadata used to update Rust-owned `DagManager` state.
///
/// Inputs:
/// - `hash`: DAG block hash. It must be nonzero.
/// - `pivot`: pivot parent hash, or zero for the current anchor root.
/// - `tips`: non-pivot parent hashes in block order.
/// - `level`: DAG level persisted on the block.
/// - `difficulty`: VDF difficulty used for non-finalized minimum-difficulty tracking.
///
/// Invariants:
/// - A block can be applied repeatedly without duplicating graph vertices or
///   non-finalized indexes.
/// - Missing parent hashes do not create edges, matching legacy graph behavior.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagManagerBlock {
    pub hash: H256,
    pub pivot: H256,
    pub tips: Vec<H256>,
    pub level: u64,
    pub difficulty: u32,
}

/// Complete snapshot used to rebuild Rust-owned `DagManager` state from the
/// C++ side while DB, transaction, event, and network ownership still lives in
/// C++.
///
/// Inputs:
/// - anchors and period mirror the legacy manager state at one point in time.
/// - `anchor_level`, `max_level`, and `dag_expiry_level` preserve legacy
///   counters that are still affected by storage and finalization side effects.
/// - `non_finalized_min_difficulty` is accepted from C++ for exact parity during
///   transitional rebuilds; subsequent Rust `add_block` calls maintain it.
/// - `non_finalized_blocks` is the ordered set of currently live blocks that
///   should be present in the in-memory DAG.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagManagerSnapshot {
    pub old_anchor: H256,
    pub anchor: H256,
    pub anchor_level: u64,
    pub period: u64,
    pub max_level: u64,
    pub dag_expiry_level: u64,
    pub non_finalized_min_difficulty: u32,
    pub non_finalized_blocks: Vec<DagManagerBlock>,
}

/// Deterministic effects produced by one finalized DAG order transition.
///
/// This type is the Rust domain contract for the stateful part of
/// `DagManager::setDagBlockOrder`. It contains only hash-level facts; storage,
/// transaction-manager, cache, event, and network side effects remain at the
/// runtime/shim boundary.
///
/// Fields:
/// - `previous_period` / `new_period`: period transition applied by the plan.
/// - `previous_anchor` / `current_anchor`: anchor transition applied by the
///   plan.
/// - `finalized_count`: legacy-compatible count of unique hashes supplied in
///   the finalized order.
/// - `dag_expiry_level`: expiry level after applying the anchor-level rule.
/// - `counter_update_hashes`: finalized-order hashes that were not present in
///   the in-memory non-finalized index before the transition and therefore need
///   persistent DAG counter/index updates for sync parity.
/// - `expired_hashes`: previously non-finalized blocks removed because they
///   are below the new expiry level or reference another expired block.
/// - `remaining_hashes`: non-finalized hashes that remain live after the
///   transition, sorted by level and hash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagManagerFinalizationPlan {
    pub previous_period: u64,
    pub new_period: u64,
    pub previous_anchor: H256,
    pub current_anchor: H256,
    pub finalized_count: usize,
    pub dag_expiry_level: u64,
    pub counter_update_hashes: Vec<H256>,
    pub expired_hashes: Vec<H256>,
    pub remaining_hashes: Vec<H256>,
}

/// Rust-owned in-memory state for deterministic `DagManager` behavior.
///
/// This type owns the total DAG graph, pivot tree, non-finalized block index,
/// block levels, frontier, anchors, period, max level, expiry level, and
/// non-finalized minimum difficulty. The DAG service owns durable updates and
/// applies the resulting graph changes to this object.
///
/// Output guarantees:
/// - Graph reads, frontier derivation, ghost path, block ordering, counters, and
///   pivot/tip metadata are derived from one Rust state object.
/// - Non-finalized block snapshots are returned in deterministic level/hash
///   order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagManagerState {
    total_dag: DagGraph,
    pivot_tree: DagGraph,
    block_levels: BTreeMap<H256, u64>,
    blocks: BTreeMap<H256, DagManagerBlock>,
    non_finalized_blocks: BTreeMap<u64, BTreeSet<H256>>,
    old_anchor: H256,
    anchor: H256,
    period: u64,
    max_level: u64,
    dag_expiry_limit: u32,
    dag_expiry_level: u64,
    non_finalized_min_difficulty: u32,
    frontier: DagFrontier,
}

impl DagManagerState {
    /// Creates a Rust-owned manager state rooted at the genesis DAG block.
    ///
    /// `genesis` must be nonzero. The initial state has period `0`, no
    /// non-finalized blocks, zero expiry level, and a frontier derived from the
    /// single genesis root.
    pub fn new(genesis: H256, dag_expiry_limit: u32) -> Result<Self> {
        if genesis == H256::zero() {
            bail!("DagManagerState requires a nonzero genesis hash");
        }

        let total_dag = DagGraph::new(genesis);
        let pivot_tree = DagGraph::new(genesis);
        let frontier = derive_frontier(&pivot_tree.ghost_path(genesis), &total_dag.leaves());
        let mut block_levels = BTreeMap::new();
        block_levels.insert(genesis, 0);

        Ok(Self {
            total_dag,
            pivot_tree,
            block_levels,
            blocks: BTreeMap::new(),
            non_finalized_blocks: BTreeMap::new(),
            old_anchor: H256::zero(),
            anchor: genesis,
            period: 0,
            max_level: 0,
            dag_expiry_limit,
            dag_expiry_level: 0,
            non_finalized_min_difficulty: u32::MAX,
            frontier,
        })
    }

    /// Replaces the current Rust state with a full snapshot from the C++ side.
    ///
    /// This is the transitional synchronization point after startup recovery and
    /// finalization, where storage cleanup and transaction side effects are
    /// still owned by C++.
    pub fn rebuild_from_snapshot(&mut self, snapshot: DagManagerSnapshot) -> Result<()> {
        if snapshot.anchor == H256::zero() {
            bail!("DagManagerState snapshot anchor must be nonzero");
        }

        self.total_dag.clear();
        self.pivot_tree.clear();
        self.block_levels.clear();
        self.blocks.clear();
        self.non_finalized_blocks.clear();

        self.old_anchor = snapshot.old_anchor;
        self.anchor = snapshot.anchor;
        self.period = snapshot.period;
        self.max_level = snapshot.max_level;
        self.dag_expiry_level = snapshot.dag_expiry_level;
        self.non_finalized_min_difficulty = snapshot.non_finalized_min_difficulty;

        self.block_levels
            .insert(snapshot.anchor, snapshot.anchor_level);
        self.total_dag
            .add_vertex_edges(snapshot.anchor, H256::zero(), &[]);
        self.pivot_tree
            .add_vertex_edges(snapshot.anchor, H256::zero(), &[]);

        for block in snapshot.non_finalized_blocks {
            self.add_non_finalized_block(block)?;
        }
        self.frontier = self.compute_frontier();

        Ok(())
    }

    /// Builds a fresh Rust DAG manager state from one snapshot.
    ///
    /// This is a convenience constructor for callers that create state from a
    /// persisted snapshot rather than mutating an existing instance.
    pub fn from_snapshot(snapshot: DagManagerSnapshot, dag_expiry_limit: u32) -> Result<Self> {
        let mut state = Self::new(snapshot.anchor, dag_expiry_limit)?;
        state.rebuild_from_snapshot(snapshot)?;
        Ok(state)
    }

    /// Adds one non-finalized block to the Rust-owned in-memory DAG state.
    ///
    /// The caller must invoke this only after C++ side validation, persistence,
    /// and transaction handling have succeeded. The method updates graph edges,
    /// block level metadata, non-finalized indexes, max level, min difficulty,
    /// and frontier.
    pub fn add_block(&mut self, block: DagManagerBlock) -> Result<()> {
        self.add_non_finalized_block(block)?;
        self.frontier = self.compute_frontier();
        Ok(())
    }

    fn add_non_finalized_block(&mut self, block: DagManagerBlock) -> Result<()> {
        if block.hash == H256::zero() {
            bail!("DagManagerState cannot add a zero DAG block hash");
        }

        if let Some(existing) = self.blocks.get(&block.hash) {
            ensure!(
                existing == &block,
                "DagManagerState cannot add conflicting metadata for hash {:?}",
                block.hash
            );
            return Ok(());
        }

        self.blocks.insert(block.hash, block.clone());

        self.block_levels.insert(block.hash, block.level);
        self.max_level = self.max_level.max(block.level);
        self.non_finalized_blocks
            .entry(block.level)
            .or_default()
            .insert(block.hash);
        self.non_finalized_min_difficulty = self.non_finalized_min_difficulty.min(block.difficulty);

        self.total_dag
            .add_vertex_edges(block.hash, block.pivot, &block.tips);
        self.pivot_tree
            .add_vertex_edges(block.hash, block.pivot, &[]);

        Ok(())
    }

    fn refresh_non_finalized_min_difficulty(&mut self) {
        self.non_finalized_min_difficulty = self
            .blocks
            .values()
            .map(|block| block.difficulty)
            .min()
            .unwrap_or(u32::MAX);
    }

    fn compute_frontier(&self) -> DagFrontier {
        derive_frontier(
            &self.pivot_tree.ghost_path(self.anchor),
            &self.total_dag.leaves(),
        )
    }
}

#[cfg(test)]
mod tests;
