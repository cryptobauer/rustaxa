//! Native ownership for the DAG manager runtime.
//!
//! The service restores and owns the deterministic DAG graph, durable storage
//! handle, proposer and verifier cursors, retry state, and pending add-block
//! publication. Bridge code may temporarily borrow a short-lived typed guard
//! while FFI-shaped task methods move into this crate; the mutex itself and its
//! poison policy never leave the native owner.

use crate::dag::{
    DAG_PROPOSER_ACTION_CONTINUE, DAG_VERIFY_DPOS_STATUS_NOT_CHECKED,
    DAG_VERIFY_DPOS_STATUS_SNAPSHOT_UNAVAILABLE, DAG_VERIFY_VDF_STATUS_NOT_CHECKED,
    DAG_VERIFY_VDF_STATUS_VALID, DagAddBlockEffectInput, DagAddBlockEffectPlan,
    DagBlockStorageLookup, DagDposAuthorizationFacts, DagFrontier, DagHashStorageLookup,
    DagManagerBlock, DagManagerFinalizationPlan, DagManagerSnapshot, DagManagerState,
    DagNonFinalizedSyncStoragePayload, DagPeriodStorageLookup, DagPersistenceCounters,
    DagPivotTipsValidation, DagProposerAttemptPlan, DagProposerAttemptPreparationInput,
    DagProposerAttemptVrfCompletionInput, DagProposerBlockIntentInput, DagProposerFrontierFacts,
    DagProposerPostPackInput, DagProposerRetryResetInput, DagProposerSignedBlockIntent,
    DagProposerSignedBlockIntentInput, DagProposerStaleProofInput,
    DagProposerStorageBlockConstructionInput, DagProposerStorageTipSelectionInput,
    DagProposerTipSelection, DagProposerUnsignedBlockIntent, DagProposerVdfWaitInput,
    DagReferenceMetadata, DagTipGas, DagVerifyGasInput, DagVerifyPrecheckStorageInput,
    DagVerifyTransactionAvailabilityInput, DagVerifyVdfDposFacts,
    apply_finalization_cleanup_from_storage, collect_non_finalized_sync_payload_from_storage,
    complete_dag_proposer_attempt_vrf, construct_dag_vdf_message, dag_block_exists_in_storage,
    dag_manager_block_from_rlp, dag_persistence_counters_from_storage,
    decide_dag_verify_vdf_dpos_authorization, ensure_proposal_period_mapping,
    finalize_dag_proposer_signed_block_intent, load_dag_block_from_storage,
    period_block_hash_from_storage, plan_dag_add_block_effects,
    plan_dag_proposer_block_construction_from_storage, plan_dag_proposer_block_intent,
    plan_dag_proposer_post_pack, plan_dag_proposer_retry_reset, plan_dag_proposer_stale_proof,
    plan_dag_proposer_tip_selection_from_storage, plan_dag_proposer_vdf_wait,
    plan_dag_verify_transaction_query, prepare_dag_proposer_attempt,
    proposal_period_for_level_from_storage, validate_dag_verify_gas,
    validate_dag_verify_transaction_availability, validate_pivot_tips_metadata,
    verify_precheck_from_storage,
};
use crate::pbft_chain::restore_pbft_chain_from_storage;
use crate::sortition::{SortitionParams, VdfParams, VrfParams};
use crate::transaction_packing_service::TransactionPackingSelection;
use anyhow::{Context, Result, anyhow, ensure};
use ethereum_types::H256;
use rustaxa_storage::Storage;
use rustaxa_types::codec::rlp::dag::DagBlockRlp;
use rustaxa_types::dag::DagBlock;
use rustaxa_vdf::vrf;
use std::collections::BTreeMap;
use std::ops::{Deref, DerefMut};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};
use tiny_keccak::{Hasher, Keccak};

/// Stable failure identifier returned when the native DAG lock is poisoned.
pub const DAG_TRANSACTION_SERVICE_DAG_LOCK_POISONED: &str =
    "DAG_TRANSACTION_SERVICE_DAG_LOCK_POISONED";

const DAG_PROPOSER_SESSION_STATUS_ACTIVE: u8 = 0;
const DAG_PROPOSER_SESSION_STATUS_COMPLETE: u8 = 1;
const DAG_PROPOSER_SESSION_STATUS_INVALID_REPORT: u8 = 2;
const DAG_VERIFY_SESSION_STATUS_ACTIVE: u8 = 0;
const DAG_VERIFY_SESSION_STATUS_COMPLETE: u8 = 1;
const DAG_VERIFY_SESSION_STATUS_INVALID_REPORT: u8 = 2;
const DAG_VERIFY_SESSION_ACTION_NONE: u8 = 0;
const DAG_VERIFY_SESSION_ACTION_TRANSACTION_QUERY: u8 = 1;
const DAG_VERIFY_SESSION_ACTION_AUTHORIZATION_FACTS: u8 = 2;
const DAG_VERIFY_SESSION_ACTION_VDF_SORTITION: u8 = 3;
const DAG_VERIFY_SESSION_ACTION_GAS: u8 = 4;

mod graph;
mod proposer_execution;
mod proposer_facts;
mod proposer_session;
mod proposer_types;
mod verification;
mod verification_execution;
mod verification_types;

use proposer_facts::{
    empty_sortition_params, proposer_observation_fingerprint,
    revalidate_proposer_session_observation,
};
use proposer_session::{
    domain_attempt_preparation_input, finish_proposer_session_step, invalid_dag_proposer_report,
    proposer_session_not_started_step, proposer_session_not_started_step_boxed,
    proposer_session_step,
};
pub use proposer_types::{
    DagProposerAddBlockReport, DagProposerObservation, DagProposerRetryState, DagProposerSession,
    DagProposerSessionAction, DagProposerSessionBeginInput, DagProposerSessionStep,
    DagProposerSigningReport, DagProposerTransactionObservation, DagProposerVdfProofReport,
    DagProposerVrfReport,
};
pub(crate) use proposer_types::{
    DagProposerFinalChainFactsPreparation, DagProposerFinalChainFactsSnapshot,
    DagProposerPackParameters,
};
use verification::{
    complete_verify_block_session, invalid_verify_block_report,
    verify_block_session_not_started_step, verify_block_session_step,
};
pub(crate) use verification_types::{
    DagVerifyBlockAuthorizationPreparation, DagVerifyBlockAuthorizationSnapshot,
};
pub use verification_types::{
    DagVerifyBlockGasReport, DagVerifyBlockSession, DagVerifyBlockSessionAction,
    DagVerifyBlockSessionInput, DagVerifyBlockSessionStep, DagVerifyBlockTransactionQuery,
    DagVerifyBlockVdfSnapshot,
};

/// Immutable inputs for restoring the native DAG owner.
#[derive(Clone, Copy, Debug)]
pub struct DagServiceConfig {
    /// Nonzero genesis DAG anchor.
    pub genesis_hash: H256,
    /// Number of levels retained behind the live DAG frontier.
    pub dag_expiry_limit: u32,
    /// Initial level whose proposal-period mapping must resolve to period zero.
    pub max_levels_per_period: u64,
}

/// One lock-consistent snapshot for non-finalized DAG synchronization.
///
/// `period` and the selected block order are observed under the same native
/// DAG lock. `storage` contains canonical block payloads plus de-duplicated
/// transaction lookups in that order. Missing transaction payloads remain
/// explicit lookup results; storage or decode failures abort the whole task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagRuntimeNonFinalizedSyncPayload {
    /// Finalized period observed while selecting non-finalized hashes.
    pub period: u64,
    /// Canonical storage materialization for the selected hashes.
    pub storage: DagNonFinalizedSyncStoragePayload,
}

/// Transaction payload retained while an add-block cursor is prepared.
#[derive(Clone)]
pub struct DagAddBlockPreparedTransaction {
    pub input_index: u64,
    pub hash: H256,
    pub trx_rlp: Vec<u8>,
    pub transaction_nonce: [u8; 32],
}

/// Copyable add-block effects retained across an unlocked account query.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct DagAddBlockStoredPlan {
    pub accepted: bool,
    pub persist_transactions: bool,
    pub persist_block: bool,
    pub add_to_graph: bool,
    pub emit_verified: bool,
    pub gossip: bool,
    pub proposed: bool,
}

/// Pending cursor for one composed accepted-DAG transition.
#[derive(Clone)]
pub struct DagAddBlockSession {
    pub cursor_id: u64,
    pub block: DagManagerBlock,
    pub block_rlp: Vec<u8>,
    pub save: bool,
    pub proposed: bool,
    pub transactions: Vec<DagAddBlockPreparedTransaction>,
    pub plan: DagAddBlockStoredPlan,
}

/// Complete crate-private mutable state serialized by [`DagService`].
///
/// Application tasks may inspect it only while holding [`DagServiceGuard`].
/// Neither state references nor guards may cross CXX or an external executor,
/// callback, sleep, asynchronous boundary, or thread handoff.
pub(crate) struct DagServiceState {
    pub(crate) state: DagManagerState,
    pub(crate) storage: Arc<Storage>,
    pub(crate) next_proposer_session_id: u64,
    pub(crate) next_verify_block_session_id: u64,
    pub(crate) next_add_block_session_id: u64,
    pub(crate) proposer_sessions: BTreeMap<u64, DagProposerSession>,
    pub(crate) proposer_retry_states: BTreeMap<[u8; 32], DagProposerRetryState>,
    pub(crate) verify_block_session: Option<DagVerifyBlockSession>,
    pub(crate) pending_add_block: Option<DagAddBlockSession>,
}

/// Committed native DAG finalization facts consumed by the application root.
pub(crate) struct DagFinalizationCommit {
    pub finalized_count: usize,
    pub expired_hashes: Vec<H256>,
    pub remove_transaction_hashes: Vec<H256>,
}

/// Native owner of DAG construction, restoration, sessions, and locking.
pub(crate) struct DagService {
    state: Mutex<DagServiceState>,
    config: DagServiceConfig,
}

impl DagService {
    /// Restores all DAG state before publishing the mutex-owning service.
    pub fn restore(storage: Arc<Storage>, config: DagServiceConfig) -> Result<Self> {
        Self::restore_with_mapping(storage, config, true)
    }

    /// Restores all DAG state without populating proposal-period mapping.
    pub fn restore_deferred_mapping(
        storage: Arc<Storage>,
        config: DagServiceConfig,
    ) -> Result<Self> {
        Self::restore_with_mapping(storage, config, false)
    }

    /// Completes deferred proposal-period mapping after companion restoration.
    pub fn complete_restore_mapping(&self, max_levels_per_period: u64) -> Result<bool> {
        self.lock()?.complete_restore_mapping(max_levels_per_period)
    }

    fn restore_with_mapping(
        storage: Arc<Storage>,
        config: DagServiceConfig,
        persist_mapping: bool,
    ) -> Result<Self> {
        Ok(Self {
            state: Mutex::new(DagServiceState::restore(storage, config, persist_mapping)?),
            config,
        })
    }

    pub(crate) const fn genesis_hash(&self) -> H256 {
        self.config.genesis_hash
    }

    /// Validates DAG pivot/tip references for one block through live graph + storage.
    pub fn runtime_validate_pivot_tips(
        &self,
        block_level: u64,
        pivot: H256,
        tips: Vec<H256>,
    ) -> Result<DagPivotTipsValidation> {
        self.lock()?.validate_pivot_tips(block_level, pivot, &tips)
    }

    /// Collects non-finalized sync payload with selected hashes loaded from storage.
    pub fn runtime_non_finalized_sync_payload(
        &self,
        known_hashes: Vec<H256>,
    ) -> Result<DagRuntimeNonFinalizedSyncPayload> {
        self.lock()?.non_finalized_sync_payload(&known_hashes)
    }

    /// Computes the deterministic DAG order for one anchor from runtime state.
    pub fn runtime_compute_order(&self, anchor: H256) -> Result<Option<Vec<H256>>> {
        Ok(self.lock()?.state.compute_order(anchor))
    }

    /// Returns one runtime frontier snapshot.
    pub fn runtime_frontier(&self) -> Result<DagFrontier> {
        Ok(self.lock()?.state.frontier().clone())
    }

    /// Returns ghost path from an explicit DAG source.
    pub fn runtime_ghost_path(&self, source: H256) -> Result<Vec<H256>> {
        Ok(self.lock()?.state.ghost_path(source))
    }

    /// Returns ghost path rooted at the current anchor.
    pub fn runtime_anchor_ghost_path(&self) -> Result<Vec<H256>> {
        Ok(self.lock()?.state.anchor_ghost_path())
    }

    /// Renders graphviz text for either total DAG or pivot tree.
    pub fn runtime_graphviz_dot(&self, pivot_tree: bool) -> Result<String> {
        Ok(self.lock()?.state.graphviz_dot(pivot_tree))
    }

    /// Checks block membership in live runtime state or storage.
    pub fn runtime_is_block_known(&self, hash: H256) -> Result<bool> {
        self.lock()?.is_block_known(hash)
    }

    /// Loads one canonical DAG block from storage.
    pub fn runtime_load_block(&self, hash: H256) -> Result<DagBlockStorageLookup> {
        self.lock()?.load_block(hash)
    }

    /// Loads storage-backed proposer tip plan for legacy block construction.
    pub fn runtime_plan_proposer_tip_selection(
        &self,
        input: DagProposerStorageTipSelectionInput,
    ) -> Result<DagProposerTipSelection> {
        self.lock()?.plan_proposer_tip_selection(input)
    }

    /// Loads proposal-period hash and found flag from storage.
    pub fn runtime_period_block_hash(&self, period: u64) -> Result<DagHashStorageLookup> {
        let lookup = period_block_hash_from_storage(self.lock()?.storage.as_ref(), period)?;
        // Period zero is the canonical pre-finalization anchor. Legacy DAG
        // verification uses the zero hash for that anchor because no
        // `PeriodData` record exists until the first PBFT block finalizes.
        if !lookup.found && period == 0 {
            return Ok(DagHashStorageLookup {
                found: true,
                hash: H256::zero(),
            });
        }
        Ok(lookup)
    }

    /// Reads persisted DAG counters from storage.
    pub fn runtime_persistence_counters(&self) -> Result<DagPersistenceCounters> {
        self.lock()?.persistence_counters()
    }

    /// Locks the complete DAG serialization domain.
    pub fn lock(&self) -> Result<DagServiceGuard<'_>> {
        Ok(DagServiceGuard(self.state.lock().map_err(|_| {
            anyhow!(DAG_TRANSACTION_SERVICE_DAG_LOCK_POISONED)
        })?))
    }
}

/// Exclusive short-lived guard over the native DAG runtime.
pub(crate) struct DagServiceGuard<'a>(MutexGuard<'a, DagServiceState>);

impl Deref for DagServiceGuard<'_> {
    type Target = DagServiceState;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for DagServiceGuard<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

#[cfg(test)]
mod tests;
