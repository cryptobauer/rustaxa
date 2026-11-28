//! Validates evidence for live finalization actions.

use super::*;

/// Result of a live action evidence check.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftFinalizationLiveMutationStatus {
    /// The reported live mutation matches the accepted Rust finalization plan.
    Accepted,
    /// The finalization plan is not an accepted executable plan.
    PlanNotAccepted,
    /// The reported action is not part of the Rust-planned runtime script.
    ActionNotPlanned,
    /// The reported action is not one of the live mutations validated here.
    ActionNotLiveMutation,
    /// Reported block period does not match the accepted finalization plan.
    PeriodMismatch,
    /// Reported PBFT block hash does not match the accepted finalization plan.
    BlockHashMismatch,
    /// Reported DAG anchor does not match the accepted finalization plan.
    AnchorMismatch,
    /// DAG finalized-count proof does not match the planned finalized DAG set.
    DagFinalizedCountMismatch,
    /// Transaction finalized-count proof does not match the planned transaction set.
    TransactionFinalizedCountMismatch,
    /// PBFT chain head after mutation does not match the finalized block.
    PbftChainHeadMismatch,
    /// PBFT chain non-null anchor after mutation does not match the finalized anchor.
    PbftChainAnchorMismatch,
    /// Reward-vote live metadata does not match the Rust-planned reset facts.
    RewardVotesMetadataMismatch,
    /// Stale extra reward votes were not cleared after the reset metadata commit.
    RewardVotesResetProvenanceMismatch,
    /// Sortition emitted change facts do not match the finalized period contract.
    SortitionChangeMismatch,
    /// Sortition post-commit live state does not match the emitted change.
    SortitionLiveStateMismatch,
    /// Executed PBFT flag did not match the accepted finalization intent.
    ExecutedFlagMismatch,
    /// PBFT manager period did not advance to the expected post-finalization period.
    ManagerPeriodMismatch,
    /// Pillar post-processing ran for a period other than the finalized PBFT period.
    PillarProcessedPeriodMismatch,
    /// Pillar post-processing used an invalid FinalChain request period.
    PillarRequestPeriodInvalid,
    /// Rust-owned anchor DAG-order cache metadata was not empty after cleanup.
    AnchorDagCacheNotCleared,
    /// FinalChain dispatch report did not confirm the executor boundary was invoked.
    FinalChainDispatchMissing,
    /// FinalChain dispatch used a blocks-per-year value different from the Rust intent.
    FinalChainBlocksPerYearMismatch,
    /// FinalChain height observed after dispatch did not reach the finalized period.
    FinalChainLastBlockMismatch,
    /// Dynamic-lambda live round counter did not match the Rust intent.
    DynamicLambdaRoundsCountMismatch,
    /// Dynamic-lambda live value did not match the Rust intent.
    DynamicLambdaValueMismatch,
    /// The report carried an unknown action code.
    UnknownAction,
}

impl PbftFinalizationLiveMutationStatus {
    /// Stable bridge code for C++.
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Accepted => 0,
            Self::PlanNotAccepted => 1,
            Self::ActionNotPlanned => 2,
            Self::ActionNotLiveMutation => 3,
            Self::PeriodMismatch => 4,
            Self::BlockHashMismatch => 5,
            Self::AnchorMismatch => 6,
            Self::DagFinalizedCountMismatch => 7,
            Self::TransactionFinalizedCountMismatch => 8,
            Self::PbftChainHeadMismatch => 9,
            Self::PbftChainAnchorMismatch => 10,
            Self::RewardVotesMetadataMismatch => 11,
            Self::RewardVotesResetProvenanceMismatch => 12,
            Self::SortitionChangeMismatch => 13,
            Self::SortitionLiveStateMismatch => 14,
            Self::ExecutedFlagMismatch => 15,
            Self::ManagerPeriodMismatch => 16,
            Self::PillarProcessedPeriodMismatch => 17,
            Self::PillarRequestPeriodInvalid => 18,
            Self::AnchorDagCacheNotCleared => 19,
            Self::FinalChainDispatchMissing => 20,
            Self::FinalChainBlocksPerYearMismatch => 21,
            Self::FinalChainLastBlockMismatch => 24,
            Self::DynamicLambdaRoundsCountMismatch => 22,
            Self::DynamicLambdaValueMismatch => 23,
            Self::UnknownAction => 255,
        }
    }
}

/// C++ executor report for PBFT finalization live mutations.
///
/// Inputs are post-action facts gathered from Rust-backed subsystem shims. Rust
/// validates that the observed mutation matches the accepted finalization plan
/// before the PBFT runtime cursor is advanced.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftFinalizationLiveMutationReport {
    /// Runtime action being reported.
    pub action: PbftFinalizationRuntimeAction,
    /// Finalized PBFT period observed by the executor.
    pub block_period: u64,
    /// Finalized PBFT block hash observed by the executor.
    pub pbft_block_hash: H256,
    /// DAG anchor hash used for this finalization.
    pub anchor_hash: H256,
    /// Number of unique DAG blocks finalized by the Rust-backed DAG runtime.
    pub dag_finalized_count: u64,
    /// Number of transactions accepted by the Rust-backed finalized-status update.
    pub finalized_transaction_count: u64,
    /// PBFT chain size after the Rust-backed PBFT-chain mutation.
    pub pbft_chain_size: u64,
    /// PBFT chain head hash after the Rust-backed PBFT-chain mutation.
    pub pbft_chain_head_hash: H256,
    /// PBFT chain last non-null anchor after the Rust-backed PBFT-chain mutation.
    pub pbft_chain_last_anchor_hash: H256,
    /// Reward-vote period after the Rust-validated live metadata reset.
    pub reward_votes_period: u64,
    /// Reward-vote round after the Rust-validated live metadata reset.
    pub reward_votes_round: u64,
    /// Reward-vote block hash after the Rust-validated live metadata reset.
    pub reward_votes_block_hash: H256,
    /// Whether Rust storage authenticated the relayed reward-reset generation.
    pub reward_votes_reset_provenance_valid: bool,
    /// Whether the committed sortition update emitted a persisted parameter change.
    pub sortition_changed: bool,
    /// Sortition change period emitted by the live runtime.
    pub sortition_change_period: u64,
    /// Sortition interval efficiency emitted by the live runtime.
    pub sortition_change_interval_efficiency: u16,
    /// Sortition threshold upper emitted by the live runtime.
    pub sortition_change_threshold_upper: u16,
    /// Current live sortition threshold after the commit.
    pub sortition_current_threshold_upper: u16,
    /// Number of cached live sortition parameter changes after the commit.
    pub sortition_params_changes_count: u64,
    /// Dynamic-lambda live round counter after applying the finalized period.
    pub rounds_count_dynamic_lambda: u32,
    /// Dynamic-lambda live value after applying the finalized period.
    pub dynamic_lambda: u32,
    /// Executed-PBFT flag after the manager runtime applies the finalization intent.
    pub executed_pbft_block: bool,
    /// PBFT manager period after the finalization period-advance action.
    pub manager_period: u64,
    /// PBFT period passed to the pillar post-processing executor.
    pub pillar_processed_period: u64,
    /// FinalChain request period used as pillar block input.
    pub pillar_request_period: u64,
    /// Number of Rust-tracked anchor DAG-order cache entries after cleanup.
    pub anchor_dag_cache_count: u64,
    /// Whether C++ dispatched the accepted period to FinalChain/EVM execution.
    pub final_chain_dispatched: bool,
    /// Blocks-per-year value passed across the FinalChain/EVM executor boundary.
    pub final_chain_blocks_per_year: u32,
    /// FinalChain last block observed after dispatch. This may lag the finalized
    /// period when the executor runs asynchronously.
    pub final_chain_last_block: u64,
}

/// Result of validating one PBFT finalization live-mutation report.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftFinalizationLiveMutationValidation {
    /// Whether the report is accepted and the runtime cursor may advance.
    pub accepted: bool,
    /// Stable status code for bridge reporting.
    pub status: PbftFinalizationLiveMutationStatus,
    /// Action that was validated.
    pub action: PbftFinalizationRuntimeAction,
    /// Stable error code, empty on success.
    pub error_code: String,
}

/// Validates a Rust-backed live-mutation report before the PBFT runtime cursor advances.
///
/// The report must match an accepted finalization plan and one of the live
/// mutation actions still executed through subsystem shims. This gives Rust
/// ownership of the action proof while C++ remains the temporary object
/// materializer and lock owner.
pub fn validate_pbft_finalization_live_mutation_report(
    plan: &PbftFinalizationPlan,
    report: PbftFinalizationLiveMutationReport,
) -> PbftFinalizationLiveMutationValidation {
    let reject = |status: PbftFinalizationLiveMutationStatus, error_code: &str| {
        PbftFinalizationLiveMutationValidation {
            accepted: false,
            status,
            action: report.action,
            error_code: error_code.to_string(),
        }
    };

    if !plan.finalize_block || plan.status != PbftFinalizationStatus::Accepted {
        return reject(
            PbftFinalizationLiveMutationStatus::PlanNotAccepted,
            "PBFT_FINALIZE_LIVE_MUTATION_PLAN_NOT_ACCEPTED",
        );
    }

    let runtime_plan = plan_pbft_finalization_runtime(plan);
    if !runtime_plan.actions.contains(&report.action) {
        return reject(
            PbftFinalizationLiveMutationStatus::ActionNotPlanned,
            "PBFT_FINALIZE_LIVE_MUTATION_ACTION_NOT_PLANNED",
        );
    }

    if !matches!(
        report.action,
        PbftFinalizationRuntimeAction::CommitRewardVotesResetRuntime
            | PbftFinalizationRuntimeAction::CommitSortitionRuntime
            | PbftFinalizationRuntimeAction::SetDagBlockOrder
            | PbftFinalizationRuntimeAction::UpdateFinalizedTransactions
            | PbftFinalizationRuntimeAction::UpdatePbftChain
            | PbftFinalizationRuntimeAction::ClearAnchorDagCache
            | PbftFinalizationRuntimeAction::ApplyDynamicLambda
            | PbftFinalizationRuntimeAction::FinalizeFinalChain
            | PbftFinalizationRuntimeAction::SetExecutedFlag
            | PbftFinalizationRuntimeAction::AdvancePeriod
            | PbftFinalizationRuntimeAction::ProcessPillarBlock
    ) {
        return reject(
            PbftFinalizationLiveMutationStatus::ActionNotLiveMutation,
            "PBFT_FINALIZE_LIVE_MUTATION_UNSUPPORTED_ACTION",
        );
    }

    if report.block_period != plan.storage_write_intent.block_period {
        return reject(
            PbftFinalizationLiveMutationStatus::PeriodMismatch,
            "PBFT_FINALIZE_LIVE_MUTATION_PERIOD_MISMATCH",
        );
    }
    if report.pbft_block_hash != plan.storage_write_intent.pbft_block_hash {
        return reject(
            PbftFinalizationLiveMutationStatus::BlockHashMismatch,
            "PBFT_FINALIZE_LIVE_MUTATION_BLOCK_HASH_MISMATCH",
        );
    }
    if report.anchor_hash != plan.storage_write_intent.anchor_hash {
        return reject(
            PbftFinalizationLiveMutationStatus::AnchorMismatch,
            "PBFT_FINALIZE_LIVE_MUTATION_ANCHOR_MISMATCH",
        );
    }

    match report.action {
        PbftFinalizationRuntimeAction::CommitRewardVotesResetRuntime => {
            if report.reward_votes_period != plan.storage_write_intent.reward_vote_period
                || report.reward_votes_round != plan.storage_write_intent.reward_vote_round
                || report.reward_votes_block_hash
                    != plan.storage_write_intent.reward_vote_block_hash
            {
                return reject(
                    PbftFinalizationLiveMutationStatus::RewardVotesMetadataMismatch,
                    "PBFT_FINALIZE_LIVE_MUTATION_REWARD_VOTES_METADATA_MISMATCH",
                );
            }
            if !report.reward_votes_reset_provenance_valid {
                return reject(
                    PbftFinalizationLiveMutationStatus::RewardVotesResetProvenanceMismatch,
                    "PBFT_FINALIZE_LIVE_MUTATION_REWARD_VOTES_RESET_PROVENANCE_MISMATCH",
                );
            }
        }
        PbftFinalizationRuntimeAction::CommitSortitionRuntime => {
            if report.sortition_changed
                && report.sortition_change_period != plan.storage_write_intent.block_period
            {
                return reject(
                    PbftFinalizationLiveMutationStatus::SortitionChangeMismatch,
                    "PBFT_FINALIZE_LIVE_MUTATION_SORTITION_CHANGE_MISMATCH",
                );
            }
            if report.sortition_changed
                && report.sortition_current_threshold_upper
                    != report.sortition_change_threshold_upper
            {
                return reject(
                    PbftFinalizationLiveMutationStatus::SortitionLiveStateMismatch,
                    "PBFT_FINALIZE_LIVE_MUTATION_SORTITION_STATE_MISMATCH",
                );
            }
        }
        PbftFinalizationRuntimeAction::SetDagBlockOrder => {
            let expected =
                unique_positioned_hash_count(&plan.storage_write_intent.dag_block_period_writes);
            if report.dag_finalized_count != expected {
                return reject(
                    PbftFinalizationLiveMutationStatus::DagFinalizedCountMismatch,
                    "PBFT_FINALIZE_LIVE_MUTATION_DAG_COUNT_MISMATCH",
                );
            }
        }
        PbftFinalizationRuntimeAction::UpdateFinalizedTransactions => {
            let expected = unique_positioned_hash_count(
                &plan.storage_write_intent.transaction_location_writes,
            );
            if report.finalized_transaction_count != expected {
                return reject(
                    PbftFinalizationLiveMutationStatus::TransactionFinalizedCountMismatch,
                    "PBFT_FINALIZE_LIVE_MUTATION_TRANSACTION_COUNT_MISMATCH",
                );
            }
        }
        PbftFinalizationRuntimeAction::UpdatePbftChain => {
            if report.pbft_chain_size != plan.storage_write_intent.block_period
                || report.pbft_chain_head_hash != plan.storage_write_intent.pbft_block_hash
            {
                return reject(
                    PbftFinalizationLiveMutationStatus::PbftChainHeadMismatch,
                    "PBFT_FINALIZE_LIVE_MUTATION_PBFT_CHAIN_HEAD_MISMATCH",
                );
            }
            if !plan.storage_write_intent.null_anchor
                && report.pbft_chain_last_anchor_hash != plan.storage_write_intent.anchor_hash
            {
                return reject(
                    PbftFinalizationLiveMutationStatus::PbftChainAnchorMismatch,
                    "PBFT_FINALIZE_LIVE_MUTATION_PBFT_CHAIN_ANCHOR_MISMATCH",
                );
            }
        }
        PbftFinalizationRuntimeAction::ClearAnchorDagCache => {
            if report.anchor_dag_cache_count != 0 {
                return reject(
                    PbftFinalizationLiveMutationStatus::AnchorDagCacheNotCleared,
                    "PBFT_FINALIZE_LIVE_MUTATION_ANCHOR_DAG_CACHE_NOT_CLEARED",
                );
            }
        }
        PbftFinalizationRuntimeAction::ApplyDynamicLambda => {
            if report.rounds_count_dynamic_lambda
                != plan.storage_write_intent.rounds_count_dynamic_lambda
            {
                return reject(
                    PbftFinalizationLiveMutationStatus::DynamicLambdaRoundsCountMismatch,
                    "PBFT_FINALIZE_LIVE_MUTATION_DYNAMIC_LAMBDA_ROUNDS_COUNT_MISMATCH",
                );
            }
            if report.dynamic_lambda != plan.storage_write_intent.dynamic_lambda {
                return reject(
                    PbftFinalizationLiveMutationStatus::DynamicLambdaValueMismatch,
                    "PBFT_FINALIZE_LIVE_MUTATION_DYNAMIC_LAMBDA_VALUE_MISMATCH",
                );
            }
        }
        PbftFinalizationRuntimeAction::FinalizeFinalChain => {
            if !report.final_chain_dispatched {
                return reject(
                    PbftFinalizationLiveMutationStatus::FinalChainDispatchMissing,
                    "PBFT_FINALIZE_LIVE_MUTATION_FINAL_CHAIN_DISPATCH_MISSING",
                );
            }
            if report.final_chain_blocks_per_year != plan.storage_write_intent.blocks_per_year {
                return reject(
                    PbftFinalizationLiveMutationStatus::FinalChainBlocksPerYearMismatch,
                    "PBFT_FINALIZE_LIVE_MUTATION_FINAL_CHAIN_BLOCKS_PER_YEAR_MISMATCH",
                );
            }
            if report.final_chain_last_block < plan.storage_write_intent.block_period {
                return reject(
                    PbftFinalizationLiveMutationStatus::FinalChainLastBlockMismatch,
                    "PBFT_FINALIZE_LIVE_MUTATION_FINAL_CHAIN_LAST_BLOCK_MISMATCH",
                );
            }
        }
        PbftFinalizationRuntimeAction::SetExecutedFlag => {
            if report.executed_pbft_block != plan.storage_write_intent.executed_pbft_status {
                return reject(
                    PbftFinalizationLiveMutationStatus::ExecutedFlagMismatch,
                    "PBFT_FINALIZE_LIVE_MUTATION_EXECUTED_FLAG_MISMATCH",
                );
            }
        }
        PbftFinalizationRuntimeAction::AdvancePeriod => {
            let Some(expected_period) = plan.storage_write_intent.block_period.checked_add(1)
            else {
                return reject(
                    PbftFinalizationLiveMutationStatus::ManagerPeriodMismatch,
                    "PBFT_FINALIZE_LIVE_MUTATION_MANAGER_PERIOD_OVERFLOW",
                );
            };
            if report.manager_period != expected_period {
                return reject(
                    PbftFinalizationLiveMutationStatus::ManagerPeriodMismatch,
                    "PBFT_FINALIZE_LIVE_MUTATION_MANAGER_PERIOD_MISMATCH",
                );
            }
        }
        PbftFinalizationRuntimeAction::ProcessPillarBlock => {
            let Some(expected_period) = plan.storage_write_intent.block_period.checked_add(1)
            else {
                return reject(
                    PbftFinalizationLiveMutationStatus::ManagerPeriodMismatch,
                    "PBFT_FINALIZE_LIVE_MUTATION_MANAGER_PERIOD_OVERFLOW",
                );
            };
            if report.manager_period != expected_period {
                return reject(
                    PbftFinalizationLiveMutationStatus::ManagerPeriodMismatch,
                    "PBFT_FINALIZE_LIVE_MUTATION_MANAGER_PERIOD_MISMATCH",
                );
            }
            if report.pillar_processed_period != plan.storage_write_intent.block_period {
                return reject(
                    PbftFinalizationLiveMutationStatus::PillarProcessedPeriodMismatch,
                    "PBFT_FINALIZE_LIVE_MUTATION_PILLAR_PROCESSED_PERIOD_MISMATCH",
                );
            }
            if report.pillar_request_period == 0
                || report.pillar_request_period >= report.pillar_processed_period
            {
                return reject(
                    PbftFinalizationLiveMutationStatus::PillarRequestPeriodInvalid,
                    "PBFT_FINALIZE_LIVE_MUTATION_PILLAR_REQUEST_PERIOD_INVALID",
                );
            }
        }
        _ => unreachable!("live mutation action checked above"),
    }

    PbftFinalizationLiveMutationValidation {
        accepted: true,
        status: PbftFinalizationLiveMutationStatus::Accepted,
        action: report.action,
        error_code: String::new(),
    }
}
