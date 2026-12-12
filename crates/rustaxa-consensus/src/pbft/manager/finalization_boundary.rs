//! Defines and prepares the manager finalization boundary and native ports.

use super::*;

/// Task-oriented port for publishing the reward-vote cursor retained by PBFT finalization.
///
/// The production implementation is [`crate::pbft_vote_runtime::PbftVerifiedVotesService`].
/// Tests may supply a deterministic implementation to exercise manager cursor
/// and error semantics without recreating verified-vote admission state.
pub trait PbftRewardVoteCursorCommitPort {
    /// Publishes or revalidates the exact durable reward-vote cursor.
    fn commit_reward_vote_cursor(
        &self,
        request: crate::pbft_vote_runtime::RewardVoteCursorCommitRequest,
    ) -> Result<crate::pbft_vote_runtime::RewardVoteCursorCommitResult>;
}

impl PbftRewardVoteCursorCommitPort for crate::pbft_vote_runtime::PbftVerifiedVotesService {
    fn commit_reward_vote_cursor(
        &self,
        request: crate::pbft_vote_runtime::RewardVoteCursorCommitRequest,
    ) -> Result<crate::pbft_vote_runtime::RewardVoteCursorCommitResult> {
        self.commit_reward_vote_cursor(request)
    }
}

/// Locked task port for preparing the reward-vote stage of PBFT finalization.
///
/// The production implementation is [`crate::pbft_vote_runtime::PbftVerifiedVotesService`].
/// The guard remains held from canonical bundle derivation through the primary
/// storage commit so concurrent admission cannot invalidate durable bytes.
pub(crate) trait PbftRewardVoteResetStageGuard {
    /// Builds the canonical reward-reset stage for one accepted finalization.
    fn prepare_reward_votes_reset_stage(
        &self,
        request: crate::pbft_vote_runtime::RewardVoteResetPrepareRequest,
    ) -> Result<crate::pbft::finalization::PbftFinalizationStorageWriteStage>;
}

impl PbftRewardVoteResetStageGuard for crate::pbft_vote_runtime::PbftVerifiedVotesServiceGuard<'_> {
    fn prepare_reward_votes_reset_stage(
        &self,
        request: crate::pbft_vote_runtime::RewardVoteResetPrepareRequest,
    ) -> Result<crate::pbft::finalization::PbftFinalizationStorageWriteStage> {
        crate::pbft_vote_runtime::PbftVoteAdmissionRuntime::prepare_reward_votes_reset_stage(
            self, request,
        )
    }
}

/// Task-oriented owner that locks verified votes for finalization preparation.
pub(crate) trait PbftRewardVoteResetStagePort {
    /// Guard held across canonical stage derivation and the primary commit.
    type Guard<'a>: PbftRewardVoteResetStageGuard
    where
        Self: 'a;

    /// Acquires the verified-vote serialization domain.
    fn lock_reward_votes(&self) -> Result<Self::Guard<'_>>;
}

impl PbftRewardVoteResetStagePort for crate::pbft_vote_runtime::PbftVerifiedVotesService {
    type Guard<'a> = crate::pbft_vote_runtime::PbftVerifiedVotesServiceGuard<'a>;

    fn lock_reward_votes(&self) -> Result<Self::Guard<'_>> {
        self.lock()
    }
}

/// Applies the finalized transactions from canonical period data and account nonces. The
/// manager checks the resulting count against the plan.
pub trait PbftFinalizedTransactionStatusPort {
    /// Applies storage, sidecar, queue, and account-purge effects for one finalized period.
    fn update_finalized_transactions_from_period_data(
        &self,
        period: u64,
        retention_window: u64,
        account_nonce_facts: Vec<crate::transaction_service::TransactionServiceAccountNonceFact>,
        period_data_rlp: &[u8],
    ) -> Result<crate::transaction_service::TransactionServiceFinalizedStatusReport>;
}

impl PbftFinalizedTransactionStatusPort for crate::dag_transaction_service::DagTransactionService {
    fn update_finalized_transactions_from_period_data(
        &self,
        period: u64,
        retention_window: u64,
        account_nonce_facts: Vec<crate::transaction_service::TransactionServiceAccountNonceFact>,
        period_data_rlp: &[u8],
    ) -> Result<crate::transaction_service::TransactionServiceFinalizedStatusReport> {
        self.transaction_update_finalized_status_from_period_data(
            period,
            retention_window,
            account_nonce_facts,
            period_data_rlp,
        )
    }
}

/// Reports the first action that requires another service, or the terminal result. Cache
/// and cursor changes refer to the same manager state.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PbftFinalizationOwnedActionDrain {
    /// Whether the native candidate DAG payload cache was cleared.
    pub cleared_anchor_dag_cache: bool,
    /// Whether native scalar manager state changed during this drain.
    pub has_snapshot: bool,
    /// Expired DAG hashes for cache cleanup.
    pub expired_dag_hashes: Vec<H256>,
    /// Whether to refresh DAG counters from the runtime.
    pub refresh_dag_counters: bool,
    /// First action not owned by this drain, or its terminal runtime step.
    pub next_step: crate::pbft::finalization::PbftFinalizationRuntimeStep,
    /// Stable high-level rejection label, empty on success.
    pub error_code: String,
}

/// Fresh finalization commits the primary batch first. Recovery derives the remaining
/// actions from storage and skips that batch. Unknown modes fail.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PbftFinalizationExecutorStartMode {
    /// Start a newly accepted plan with its complete primary storage batch.
    Fresh {
        /// Caller-prepared primary stages; native sortition preparation may
        /// append its exact stage before the atomic commit.
        primary_stages: Vec<crate::pbft::finalization::PbftFinalizationStorageWriteStage>,
        /// Whether primary persistence must use a synchronous commit.
        sync: bool,
    },
    /// Resume an already-persisted plan from the current FinalChain height.
    Resume {
        /// FinalChain height used only for durable replay classification.
        final_chain_last_block: u64,
    },
    /// Reject an unrecognized boundary mode after clearing stale session state.
    Unknown,
}

/// The mode separates inputs for a fresh commit from inputs for recovery.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PbftFinalizationExecutorStartRequest {
    /// Accepted finalization intent retained for validation and replay.
    pub plan: crate::pbft::finalization::PbftFinalizationPlan,
    /// Typed fresh, resume, or fail-closed unknown operation.
    pub mode: PbftFinalizationExecutorStartMode,
}

/// Returns the first action that requires the caller, or a terminal result. The snapshot
/// and cache changes come from the same manager lock acquisition.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PbftFinalizationExecutorBoundary {
    /// First external action or terminal finalization step.
    pub next_step: crate::pbft::finalization::PbftFinalizationRuntimeStep,
    /// Whether native draining cleared the candidate DAG payload cache.
    pub cleared_anchor_dag_cache: bool,
    /// Whether the manager published updated state while processing these actions.
    pub has_snapshot: bool,
    /// Expired DAG hashes from the native DAG finalization action.
    pub expired_dag_hashes: Vec<H256>,
    /// Whether to refresh DAG counters from the runtime.
    pub refresh_dag_counters: bool,
    /// Lock-coherent manager snapshot captured before returning the boundary.
    pub snapshot: PbftManagerRuntimeSnapshot,
    /// Stable operation-level error label, empty on success.
    pub error_code: String,
}

pub(crate) fn base_owned_finalization_live_report(
    action: crate::pbft::finalization::PbftFinalizationRuntimeAction,
    write_set: &crate::pbft::finalization::PbftFinalizationStorageWriteIntent,
) -> crate::pbft::finalization::PbftFinalizationLiveMutationReport {
    crate::pbft::finalization::PbftFinalizationLiveMutationReport {
        action,
        block_period: write_set.block_period,
        pbft_block_hash: write_set.pbft_block_hash,
        anchor_hash: write_set.anchor_hash,
        dag_finalized_count: 0,
        finalized_transaction_count: 0,
        pbft_chain_size: 0,
        pbft_chain_head_hash: H256::zero(),
        pbft_chain_last_anchor_hash: H256::zero(),
        reward_votes_period: 0,
        reward_votes_round: 0,
        reward_votes_block_hash: H256::zero(),
        reward_votes_reset_provenance_valid: false,
        sortition_changed: false,
        sortition_change_period: 0,
        sortition_change_interval_efficiency: 0,
        sortition_change_threshold_upper: 0,
        sortition_current_threshold_upper: 0,
        sortition_params_changes_count: 0,
        rounds_count_dynamic_lambda: 0,
        dynamic_lambda: 0,
        executed_pbft_block: false,
        manager_period: 0,
        pillar_processed_period: 0,
        pillar_request_period: 0,
        anchor_dag_cache_count: 0,
        final_chain_dispatched: false,
        final_chain_blocks_per_year: 0,
        final_chain_last_block: 0,
    }
}

pub(super) fn owned_finalization_drain_outcome(
    cleared_anchor_dag_cache: bool,
    has_snapshot: bool,
    next_step: crate::pbft::finalization::PbftFinalizationRuntimeStep,
    error_code: &str,
) -> PbftFinalizationOwnedActionDrain {
    PbftFinalizationOwnedActionDrain {
        cleared_anchor_dag_cache,
        has_snapshot,
        expired_dag_hashes: Vec::new(),
        refresh_dag_counters: false,
        next_step,
        error_code: error_code.to_string(),
    }
}

/// Hold the manager lock before the chain and sortition locks. The manager verifies the
/// period and canonical payload, then retains the preview for publication after the batch
/// commits. A caller-supplied sortition stage is invalid.
pub fn prepare_pbft_finalization_sortition(
    runtime: &mut PbftManagerRuntimeState,
    dag_transaction_service: &crate::dag_transaction_service::DagTransactionService,
    write_set: &crate::pbft::finalization::PbftFinalizationStorageWriteIntent,
    stages: &mut Vec<crate::pbft::finalization::PbftFinalizationStorageWriteStage>,
) -> Result<()> {
    const SORTITION_STAGE: u8 = 3;

    anyhow::ensure!(
        stages.iter().all(|stage| {
            stage.stage != SORTITION_STAGE
                && !stage.has_sortition_params_change
                && stage.sortition_params_change_period == 0
                && stage.sortition_params_change_interval_efficiency == 0
                && stage.sortition_params_change_threshold_upper == 0
        }),
        "PBFT_FINALIZE_SORTITION_STAGE_CALLER_OWNED"
    );
    if !write_set.update_sortition_params {
        return Ok(());
    }

    let non_empty_pbft_chain_size = {
        let chain = runtime.chain.read().expect("PBFT chain lock poisoned");
        let head = chain.state.head();
        let expected_period = head
            .size
            .checked_add(1)
            .ok_or_else(|| anyhow!("PBFT_FINALIZE_SORTITION_CHAIN_SIZE_OVERFLOW"))?;
        anyhow::ensure!(
            expected_period == write_set.block_period,
            "PBFT_FINALIZE_SORTITION_CHAIN_HEAD_PERIOD_MISMATCH"
        );
        head.non_empty_size
            .checked_add(1)
            .ok_or_else(|| anyhow!("PBFT_FINALIZE_SORTITION_NON_EMPTY_SIZE_OVERFLOW"))?
    };

    let counts = crate::sortition::decode_period_efficiency_counts(&write_set.period_data_rlp)
        .context("PBFT_FINALIZE_SORTITION_PERIOD_DATA")?;
    anyhow::ensure!(
        counts.has_pivot == !write_set.null_anchor,
        "PBFT_FINALIZE_SORTITION_PIVOT_MISMATCH"
    );
    let finalized_period =
        crate::dag_transaction_service::DagTransactionSortitionFinalizationRequest {
            period: write_set.block_period,
            efficiency_counts: counts,
            non_empty_pbft_chain_size,
        };
    let commit_request =
        crate::dag_transaction_service::DagTransactionSortitionFinalizationCommitRequest {
            finalized_period,
            expected_change: dag_transaction_service.preview_finalized_period(finalized_period)?,
        };
    if let Some(change) = commit_request.expected_change {
        stages.push(
            crate::pbft::finalization::PbftFinalizationStorageWriteStage {
                stage: SORTITION_STAGE,
                has_sortition_params_change: true,
                sortition_params_change_period: change.period,
                sortition_params_change_interval_efficiency: change.interval_efficiency,
                sortition_params_change_threshold_upper: change.threshold_upper,
                ..Default::default()
            },
        );
    }
    runtime.finalization_sortition_commit_request = Some(commit_request);
    Ok(())
}

/// Rejects caller-owned reward-vote stages before fresh finalization.
///
/// The caller already holds the manager serialization guard. Any stage code,
/// payload gate, payload bytes, or delete keys associated with reward reset are
/// rejected. After this check, fresh start acquires verified votes, derives the
/// canonical stage, and retains that guard through sortition preparation and
/// the primary storage commit.
pub(crate) fn reject_caller_owned_reward_vote_stages(
    stages: &[crate::pbft::finalization::PbftFinalizationStorageWriteStage],
) -> Result<()> {
    const REWARD_VOTES_RESET_STAGE: u8 = 4;

    anyhow::ensure!(
        stages.iter().all(|stage| {
            stage.stage != REWARD_VOTES_RESET_STAGE
                && !stage.has_reward_votes_reset
                && stage.reward_votes_bundle_rlp.is_empty()
                && stage.extra_reward_vote_hashes.is_empty()
        }),
        "PBFT_FINALIZE_REWARD_VOTES_STAGE_CALLER_OWNED"
    );
    Ok(())
}

pub(super) fn prepare_pbft_finalization_reward_votes<G: PbftRewardVoteResetStageGuard>(
    verified_votes: &G,
    write_set: &crate::pbft::finalization::PbftFinalizationStorageWriteIntent,
    stages: &mut Vec<crate::pbft::finalization::PbftFinalizationStorageWriteStage>,
) -> Result<()> {
    stages.push(verified_votes.prepare_reward_votes_reset_stage(
        crate::pbft_vote_runtime::RewardVoteResetPrepareRequest {
            requested: true,
            cursor: crate::pbft_vote_runtime::RewardVoteCursor {
                period: write_set.reward_vote_period,
                round: write_set.reward_vote_round,
                step: write_set.reward_vote_step,
                block_hash: write_set.reward_vote_block_hash,
            },
        },
    )?);
    Ok(())
}
