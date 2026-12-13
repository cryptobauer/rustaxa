//! Restores the PBFT cursor and orders the actions for one manager tick. Certification and
//! round advancement precede the wallet eligibility decision. An action that makes early
//! progress can request a new tick.

use anyhow::{Context, Result, anyhow};
use ethereum_types::H256;
use rlp::RlpStream;
use rustaxa_storage::{Column, Storage, StorageWriteBatch};
use rustaxa_types::codec::rlp::dag::FinalizedDagBlockBundleRlp;
use std::collections::{BTreeMap, VecDeque};
use std::ops::{Deref, DerefMut};
use std::sync::{Arc, Mutex, MutexGuard};

const PBFT_MGR_FIELD_ROUND: u8 = 0;
const PBFT_MGR_FIELD_STEP: u8 = 1;
const PBFT_MGR_FIELD_LAMBDA: u8 = 2;
pub(crate) const PBFT_MGR_STATUS_EXECUTED_BLOCK: u8 = 0;
const PBFT_MGR_STATUS_NEXT_VOTED_SOFT_VALUE: u8 = 2;
const PBFT_MGR_STATUS_NEXT_VOTED_NULL_BLOCK_HASH: u8 = 3;

mod block_validation;
mod broadcast;
mod effect;
mod finalization_boundary;
mod finalization_dag;
mod finalization_drain;
mod finalization_executor;
mod finalization_rewards;
mod finalization_start;
mod finalization_transactions;
mod leader;
mod leader_types;
mod period_advance;
mod proposal;
mod proposal_types;
mod runtime_publication;
mod runtime_session;
mod runtime_state;
mod runtime_types;
mod startup;
mod startup_replay;
mod state_action;
mod state_action_session;
mod state_action_types;
mod storage;
mod sync_admission;
mod sync_admission_reports;
mod timing;
mod transition;
mod transition_types;
mod validation_types;

pub use block_validation::{
    PbftManagerBlockValidationSession, create_pbft_manager_block_validation_session,
    next_pbft_manager_block_validation_session, plan_pbft_manager_block_validation,
    report_pbft_manager_block_validation_session_check,
};
pub use broadcast::{
    PbftManagerBroadcastAction, PbftManagerBroadcastFact, PbftManagerBroadcastPlan,
    PbftManagerBroadcastReport, PbftManagerBroadcastReportResult, PbftManagerBroadcastStatus,
    plan_pbft_manager_broadcast, report_pbft_manager_broadcast,
};
pub use effect::PbftManagerEffectKind;
pub use finalization_boundary::{
    PbftFinalizationExecutorBoundary, PbftFinalizationExecutorStartMode,
    PbftFinalizationExecutorStartRequest, PbftFinalizationOwnedActionDrain,
    PbftFinalizedTransactionStatusPort, PbftRewardVoteCursorCommitPort,
    prepare_pbft_finalization_sortition,
};
pub(crate) use finalization_boundary::{
    PbftRewardVoteResetStageGuard, PbftRewardVoteResetStagePort,
    base_owned_finalization_live_report, reject_caller_owned_reward_vote_stages,
};
use finalization_boundary::{
    owned_finalization_drain_outcome, prepare_pbft_finalization_reward_votes,
};
pub use leader::{
    pbft_manager_proposal_rank_hash, pbft_manager_voter_index_hash,
    plan_pbft_manager_leader_candidates, plan_pbft_manager_leader_selection,
};
pub use leader_types::{
    PbftManagerLeaderBlockValidationStatus, PbftManagerLeaderCandidateFact,
    PbftManagerLeaderCandidateInputFact, PbftManagerLeaderCandidatePlan,
    PbftManagerLeaderCandidateStatus, PbftManagerLeaderSelectionPlan,
    PbftManagerLeaderSelectionStatus, PbftManagerLeaderValidBlockCommand,
};
use period_advance::rejected_advance_period_plan;
pub use period_advance::{
    PbftManagerAdvancePeriodAction, PbftManagerAdvancePeriodActionReport,
    PbftManagerAdvancePeriodActionReportResult, PbftManagerAdvancePeriodActionReportStatus,
    PbftManagerAdvancePeriodFact, PbftManagerAdvancePeriodPlan,
    plan_pbft_manager_advance_period_after_reset,
    validate_pbft_manager_advance_period_action_report,
};
pub use proposal::{
    PbftManagerProposalSession, abort_pbft_manager_proposal_session,
    create_pbft_manager_proposal_session, next_pbft_manager_proposal_session,
    report_pbft_manager_proposal_dag_order,
};
pub(crate) use proposal::{report_local_proposal_order, stale_pbft_manager_proposal_session_step};
pub use proposal_types::{
    PbftManagerProposalAction, PbftManagerProposalDagBlockFact, PbftManagerProposalDagOrderReport,
    PbftManagerProposalInitialFact, PbftManagerProposalSessionStep, PbftManagerProposalStatus,
    PbftManagerProposalWalletFact,
};
pub use runtime_session::{
    PbftManagerRuntimeActionReport, PbftManagerRuntimeSession, PbftManagerRuntimeSessionStep,
    abort_pbft_manager_runtime_session, create_pbft_manager_runtime_session,
    next_pbft_manager_runtime_action, report_pbft_manager_runtime_action,
};
pub use runtime_types::{
    PbftManagerRuntimeAction, PbftManagerRuntimeActionResultCode, PbftManagerRuntimeStateCode,
    PbftManagerRuntimeStatus, PbftManagerRuntimeTickFact,
};
use rustaxa_types::keccak256;
pub(crate) use startup::prepare_pbft_manager_runtime_from_storage;
use startup::{PbftManagerLifecyclePolicy, PbftManagerStartupStep};
pub use startup::{
    PbftManagerStartupRestoreFact, PbftManagerStartupRestoreStatus, PbftManagerStorageStartupFact,
    create_pbft_manager_runtime_from_storage, restore_pbft_manager_runtime,
};
pub use startup_replay::{
    PbftManagerStartupReplayPeriod, PbftManagerStartupReplayRangeFact,
    PbftManagerStartupReplayRangePlan, load_pbft_manager_startup_replay_period,
    plan_pbft_manager_startup_replay_ranges,
};
pub use state_action::plan_pbft_manager_state_action;
pub use state_action_session::{
    PbftManagerStateActionEffectSession, create_pbft_manager_state_action_effect_session,
    next_pbft_manager_state_action_effect_session, plan_pbft_manager_state_action_effects,
    report_pbft_manager_state_action_effect_session,
};
pub use state_action_types::{
    PbftManagerStateActionEffect, PbftManagerStateActionEffectPlan,
    PbftManagerStateActionEffectReport, PbftManagerStateActionEffectResultCode,
    PbftManagerStateActionFact, PbftManagerStateActionIntent, PbftManagerStateActionPlan,
    PbftManagerStateActionSessionStatus, PbftManagerStateActionSessionStep,
    PbftManagerStateActionStatus,
};
pub(crate) use storage::{append_transition_storage_to_batch, check_owner_period_reset_storage};
pub use storage::{
    apply_executed_block_reset_storage, apply_next_voted_status_storage,
    apply_pbft_manager_cursor_field_storage, apply_pbft_manager_transition_storage,
    save_cert_voted_block_in_round_storage,
};
use sync_admission::{apply_native_pbft_sync_queue_effects, clear_terminal_pbft_sync_admission};
pub(crate) use sync_admission_reports::{
    PbftSyncAdmissionFinalChainHashRequestIdentity, PbftSyncAdmissionPillarRequestIdentity,
    PbftSyncAdmissionRewardRequestIdentity, PbftSyncAdmissionTransactionRequestIdentity,
};
pub use timing::{
    PbftManagerSleepFact, PbftManagerSleepPlan, plan_pbft_manager_runtime_sleep_until_next_step,
    plan_pbft_manager_sleep_until_next_step,
};
use transition::reject_transition_plan;
pub use transition::{
    PbftManagerAdvanceRoundFact, PbftManagerAdvanceRoundPlan, plan_pbft_manager_advance_round,
    plan_pbft_manager_transition,
};
pub use transition_types::{
    PbftManagerLifecycleTransitionRequest, PbftManagerTransitionFact, PbftManagerTransitionKind,
    PbftManagerTransitionPlan, PbftManagerTransitionStatus, PbftManagerTransitionStorageResult,
    PbftManagerTransitionStorageStatus,
};
pub use validation_types::{
    PbftCandidateDagPreparationStatus, PbftManagerBlockValidationAction,
    PbftManagerBlockValidationFact, PbftManagerBlockValidationFactStatus,
    PbftManagerBlockValidationNextCheck, PbftManagerBlockValidationPlan,
    PbftManagerBlockValidationStatus, PbftManagerFinalChainHashStatus,
    PbftManagerFinalChainHashValidationResult,
};

/// [`PbftManagerService::lock`] protects the cursor and its active sessions. Release the
/// guard before calling an external executor or transport.
pub struct PbftManagerRuntimeState {
    /// Deterministic PBFT manager scalar state restored from durable storage.
    pub state: PbftManagerRuntime,
    /// Shared storage used by manager persistence and startup replay.
    pub storage: Arc<Storage>,
    /// Ordered finalized-period queue consumed by PBFT synchronization.
    pub(crate) period_data_queue: crate::pbft::period_data_queue::PeriodDataQueue,
    /// Active queue-drain cursor, reset whenever a new drain begins.
    pub(crate) pbft_sync_queue_drain_session: crate::pbft::sync::PbftSyncQueueDrainSession,
    /// Optional admission cursor for the PBFT sync item currently being checked.
    pub pbft_sync_admission_session: Option<crate::pbft::sync::PbftSyncAdmissionSession>,
    /// Monotonic identity for the currently published PBFT sync admission cursor.
    pub(crate) pbft_sync_admission_generation: u64,
    /// Optional cursor for applying one manager state-action effect sequence.
    pub(crate) state_action_effect_session: Option<PbftManagerStateActionEffectSession>,
    /// Optional daemon-tick planning cursor.
    pub(crate) runtime_session: Option<PbftManagerRuntimeSession>,
    pub(crate) runtime_session_identity: Option<std::sync::Arc<()>>,
    /// Optional PBFT block-proposal planning cursor.
    pub(crate) proposal_session: Option<PbftManagerProposalSession>,
    /// Monotonic identity of the currently published proposal cursor.
    pub(crate) proposal_session_generation: u64,
    /// Optional finalization executor state for the current PBFT block.
    pub finalization_runtime_session:
        Option<crate::pbft::finalization::PbftFinalizationRuntimeState>,
    /// Optional immutable plan paired with the active finalization executor.
    pub finalization_runtime_plan: Option<crate::pbft::finalization::PbftFinalizationPlan>,
    /// Exact native sortition commit request retained until finalization commits.
    pub finalization_sortition_commit_request:
        Option<crate::dag_transaction_service::DagTransactionSortitionFinalizationCommitRequest>,
    /// Process-local reset proof bound to the active finalization session.
    pub finalization_reward_votes_reset_generation: u64,
    /// Native PBFT chain owner used by manager operations in the same lock domain.
    pub chain: crate::pbft::chain::PbftChainService,
}

/// Native owner of the PBFT manager serialization and runtime-state domain.
///
/// Construction consumes a restored manager runtime, shared storage, and PBFT
/// chain service. [`Self::lock`] serializes every manager/session mutation and
/// returns a guard that dereferences to [`PbftManagerRuntimeState`]. A poisoned
/// lock is treated as an unrecoverable consensus invariant failure.
#[derive(Clone)]
pub struct PbftManagerService {
    runtime: Arc<Mutex<PbftManagerRuntimeState>>,
}

/// Exclusive native PBFT manager runtime guard.
///
/// The guard is produced by [`PbftManagerService::lock`], provides immutable
/// and mutable field access through `Deref`/`DerefMut`, and releases the native
/// manager serialization domain when dropped.
pub struct PbftManagerGuard<'a>(MutexGuard<'a, PbftManagerRuntimeState>);

impl Deref for PbftManagerGuard<'_> {
    type Target = PbftManagerRuntimeState;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for PbftManagerGuard<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

/// Cursor and status flags restored for manager startup.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftManagerRuntimeSnapshot {
    /// Restore/apply status.
    pub status: PbftManagerStartupRestoreStatus,
    /// Current PBFT manager state.
    pub state: PbftManagerRuntimeStateCode,
    /// Current PBFT period.
    pub period: u64,
    /// Current PBFT round.
    pub round: u64,
    /// Current PBFT step.
    pub step: u64,
    /// Current-round lambda in milliseconds.
    pub current_round_lambda_ms: u64,
    /// Next-step deadline in milliseconds.
    pub next_step_time_ms: u64,
    /// Live dynamic-lambda accumulator restored from storage.
    pub rounds_count_dynamic_lambda: u32,
    /// Live dynamic lambda in milliseconds.
    pub dynamic_lambda_ms: u32,
    /// Live executed-block flag.
    pub executed_pbft_block: bool,
    /// Live next-voted-value flag.
    pub already_next_voted_value: bool,
    /// Live next-voted-null flag.
    pub already_next_voted_null: bool,
    /// Live round-vote broadcast counter.
    pub broadcast_votes_counter: u32,
    /// Live round-vote rebroadcast counter.
    pub rebroadcast_votes_counter: u32,
    /// Live reward-vote broadcast counter.
    pub broadcast_reward_votes_counter: u32,
    /// Live reward-vote rebroadcast counter.
    pub rebroadcast_reward_votes_counter: u32,
    /// Whether the manager has an active cert-voted PBFT block metadata record.
    pub has_cert_voted_block: bool,
    /// PBFT period of the active cert-voted block metadata.
    pub cert_voted_block_period: u64,
    /// PBFT round that produced the active cert-voted block metadata.
    pub cert_voted_block_round: u64,
    /// Hash of the active cert-voted PBFT block.
    pub cert_voted_block_hash: H256,
    /// Persist the normalized step before publishing the restored cursor.
    pub persist_normalized_step: bool,
    /// Whether to restart the second-finish polling timer.
    pub reset_second_finish_start: bool,
    /// Stable error detail for rejected startup facts.
    pub error_code: String,
}

/// Holds the cursor restored at startup. Publish a durable transition here only after its
/// batch commits.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftManagerRuntime {
    snapshot: PbftManagerRuntimeSnapshot,
    cached_candidate_dag_payloads:
        BTreeMap<H256, crate::dag_service::DagRuntimeNonFinalizedSyncPayload>,
    policy: PbftManagerLifecyclePolicy,
    last_committed_reset: Option<PbftManagerCommittedReset>,
    startup_step: Option<PbftManagerStartupStep>,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
struct PbftManagerCommittedReset {
    target_period: u64,
    reset_executed_block_follow_up: bool,
    reset_current_round_timer: bool,
}

impl PbftManagerService {
    /// Creates the native PBFT manager owner.
    ///
    /// The supplied runtime, storage, and chain are installed atomically into
    /// one initially idle runtime state. All session slots start empty, queue
    /// draining starts from a fresh cursor, and the reward-vote reset
    /// generation starts at zero.
    pub fn new(
        state: PbftManagerRuntime,
        storage: Arc<Storage>,
        chain: crate::pbft::chain::PbftChainService,
    ) -> Self {
        Self {
            runtime: Arc::new(Mutex::new(PbftManagerRuntimeState {
                state,
                storage,
                period_data_queue: crate::pbft::period_data_queue::PeriodDataQueue::new(),
                pbft_sync_queue_drain_session:
                    crate::pbft::sync::create_pbft_sync_queue_drain_session(),
                pbft_sync_admission_session: None,
                pbft_sync_admission_generation: 0,
                state_action_effect_session: None,
                runtime_session: None,
                runtime_session_identity: None,
                proposal_session: None,
                proposal_session_generation: 0,
                finalization_runtime_session: None,
                finalization_runtime_plan: None,
                finalization_sortition_commit_request: None,
                finalization_reward_votes_reset_generation: 0,
                chain,
            })),
        }
    }

    /// Locks the manager and its active sessions. Panics if a previous panic poisoned the
    /// lock because the state may be partially updated.
    pub fn lock(&self) -> PbftManagerGuard<'_> {
        PbftManagerGuard(self.runtime.lock().expect("PBFT manager lock poisoned"))
    }

    /// Decodes and admits one exact encoded period-data payload.
    ///
    /// Decoding completes before the manager lock is acquired. Malformed bytes
    /// and checked-arithmetic failures therefore leave both the queue and chain
    /// cursor unchanged; sequencing mismatches are returned in the normal push
    /// outcome.
    pub fn push_encoded_period_data_queue(
        &self,
        request: crate::pbft::period_data_queue::EncodedPeriodDataQueuePushRequest,
    ) -> Result<crate::pbft::period_data_queue::PeriodDataQueuePushOutcome> {
        let decoded =
            crate::pbft::period_data_queue::decode_encoded_period_data_queue_push(request)?;
        let mut manager = self.lock();
        let chain_size = manager.chain.head().size;
        manager
            .period_data_queue
            .push(decoded.with_chain_size(chain_size))
    }

    /// Copies the cursor while holding the manager lock.
    pub(crate) fn snapshot(&self) -> PbftManagerRuntimeSnapshot {
        self.lock().state.snapshot()
    }
}

#[cfg(test)]
mod tests;
