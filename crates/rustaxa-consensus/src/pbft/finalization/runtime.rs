//! Orders finalization actions and validates reports as the cursor advances.

use super::*;

/// Actions run in finalization order. The numeric codes identify actions in executor
/// reports.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftFinalizationRuntimeAction {
    /// Apply primary finalized-period storage writes.
    ApplyPrimaryStorage,
    /// Commit reward-vote reset metadata to the live vote manager.
    CommitRewardVotesResetRuntime,
    /// Update finalized DAG block ordering in the live DAG manager.
    SetDagBlockOrder,
    /// Update finalized transaction bookkeeping in the live transaction manager.
    UpdateFinalizedTransactions,
    /// Update the live PBFT chain head.
    UpdatePbftChain,
    /// Clear cached anchor DAG order state.
    ClearAnchorDagCache,
    /// Apply dynamic-lambda live state from the dynamic-lambda planner.
    ApplyDynamicLambda,
    /// Dispatch final-chain finalization for the accepted period.
    FinalizeFinalChain,
    /// Persist the executed-PBFT status after final-chain dispatch.
    PersistExecutedStatus,
    /// Mark the live PBFT manager as having executed the block.
    SetExecutedFlag,
    /// Advance the PBFT manager period.
    AdvancePeriod,
    /// Terminal action for the finalization cursor.
    Complete,
    /// Commit the live sortition runtime after primary storage has succeeded.
    CommitSortitionRuntime,
    /// Run pillar post-processing after the PBFT period has advanced.
    ProcessPillarBlock,
}

/// A rejected intent produces no actions.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftFinalizationRuntimePlan {
    /// True when the candidate should execute finalization side effects.
    pub finalize_block: bool,
    /// Finalization planner status carried through for telemetry.
    pub status: PbftFinalizationStatus,
    /// Execute these actions in order.
    pub actions: Vec<PbftFinalizationRuntimeAction>,
}

/// Runtime executor state status for the PBFT finalization action script.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftFinalizationRuntimeStatus {
    /// Runtime is ready to return or accept another action.
    Active,
    /// Runtime completed all planned actions successfully.
    Complete,
    /// Runtime was created from a rejected finalization plan.
    RejectedPlan,
    /// The report names a different action from the one at the cursor.
    ActionMismatch,
    /// Caller reported that the planned action failed.
    ActionFailed,
    /// Runtime state is internally inconsistent.
    ContractError,
    /// Unknown status code.
    Unknown,
}

impl PbftFinalizationRuntimeStatus {
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Active => 0,
            Self::Complete => 1,
            Self::RejectedPlan => 2,
            Self::ActionMismatch => 3,
            Self::ActionFailed => 4,
            Self::ContractError => 255,
            Self::Unknown => 254,
        }
    }
}

/// The cursor advances only after the executor reports the pending action.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftFinalizationRuntimeState {
    /// Finalization candidate status carried from the intent planner.
    pub finalization_status: PbftFinalizationStatus,
    /// Runtime executor status.
    pub runtime_status: PbftFinalizationRuntimeStatus,
    /// Ordered side-effect script.
    pub actions: Vec<PbftFinalizationRuntimeAction>,
    /// Zero-based position of the next action.
    pub next_action_index: u32,
    /// Last successfully reported action, if any.
    pub last_action: Option<PbftFinalizationRuntimeAction>,
    /// Failed or mismatched action, if any.
    pub failed_action: Option<PbftFinalizationRuntimeAction>,
    /// Error code for terminal failures.
    pub error_code: String,
}

/// Next runtime action.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftFinalizationRuntimeStep {
    /// Runtime executor status at the time of the request.
    pub runtime_status: PbftFinalizationRuntimeStatus,
    /// Whether the action is ready to run.
    pub has_action: bool,
    /// Next required action.
    pub action: Option<PbftFinalizationRuntimeAction>,
    /// Index of `action` in the runtime script.
    pub action_index: u32,
    /// True when the runtime has completed all actions.
    pub complete: bool,
    /// Error code for terminal failures.
    pub error_code: String,
}

/// Result of one finalization action.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftFinalizationRuntimeActionResult {
    /// Must match the pending action.
    pub action: PbftFinalizationRuntimeAction,
    /// Whether the action completed successfully.
    pub success: bool,
    /// Stable action-specific status reported by the executor.
    ///
    /// Storage actions must report a successful finalized-period apply status.
    /// Non-storage actions must report zero on success. Failed actions may use
    /// any non-zero status as diagnostic payload through `error_code`.
    pub status: u8,
    /// Optional error code from the executor.
    pub error_code: String,
}

/// Returns the ordered actions for an accepted intent and an empty list for a rejection.
pub fn plan_pbft_finalization_runtime(plan: &PbftFinalizationPlan) -> PbftFinalizationRuntimePlan {
    if !plan.finalize_block || plan.status != PbftFinalizationStatus::Accepted {
        return PbftFinalizationRuntimePlan {
            finalize_block: false,
            status: plan.status,
            actions: Vec::new(),
        };
    }

    let mut actions = Vec::new();
    if plan.storage_write_intent.persist_pbft_head || plan.storage_write_intent.persist_period_data
    {
        actions.push(PbftFinalizationRuntimeAction::ApplyPrimaryStorage);
    }
    if plan.cleanup.update_sortition_params {
        actions.push(PbftFinalizationRuntimeAction::CommitSortitionRuntime);
    }
    if plan.cleanup.reset_reward_votes {
        actions.push(PbftFinalizationRuntimeAction::CommitRewardVotesResetRuntime);
    }
    if plan.cleanup.set_dag_block_order {
        actions.push(PbftFinalizationRuntimeAction::SetDagBlockOrder);
    }
    if plan.cleanup.update_finalized_transactions_status {
        actions.push(PbftFinalizationRuntimeAction::UpdateFinalizedTransactions);
    }
    if plan.cleanup.update_pbft_chain {
        actions.push(PbftFinalizationRuntimeAction::UpdatePbftChain);
    }
    if plan.cleanup.clear_anchor_dag_cache {
        actions.push(PbftFinalizationRuntimeAction::ClearAnchorDagCache);
    }
    if plan.storage_write_intent.apply_dynamic_lambda_update {
        actions.push(PbftFinalizationRuntimeAction::ApplyDynamicLambda);
    }
    if plan.cleanup.finalize_final_chain {
        actions.push(PbftFinalizationRuntimeAction::FinalizeFinalChain);
    }
    if plan.storage_write_intent.persist_executed_pbft_status {
        actions.push(PbftFinalizationRuntimeAction::PersistExecutedStatus);
    }
    if plan.executed_pbft_block {
        actions.push(PbftFinalizationRuntimeAction::SetExecutedFlag);
    }
    if plan.cleanup.advance_period {
        actions.push(PbftFinalizationRuntimeAction::AdvancePeriod);
    }
    if plan.cleanup.process_pillar_block {
        actions.push(PbftFinalizationRuntimeAction::ProcessPillarBlock);
    }

    PbftFinalizationRuntimePlan {
        finalize_block: true,
        status: plan.status,
        actions,
    }
}

/// Starts a stateful PBFT finalization runtime executor from a runtime plan.
///
/// The executor owns only ordering state. A manager-owned drain or an external
/// subsystem executor must call `next_pbft_finalization_runtime_action`,
/// perform the current action, and report the result through
/// `report_pbft_finalization_runtime_action`.
pub fn start_pbft_finalization_runtime(
    plan: &PbftFinalizationRuntimePlan,
) -> PbftFinalizationRuntimeState {
    if !plan.finalize_block || plan.status != PbftFinalizationStatus::Accepted {
        return PbftFinalizationRuntimeState {
            finalization_status: plan.status,
            runtime_status: PbftFinalizationRuntimeStatus::RejectedPlan,
            actions: Vec::new(),
            next_action_index: 0,
            last_action: None,
            failed_action: None,
            error_code: "PBFT_FINALIZE_RUNTIME_REJECTED_PLAN".to_string(),
        };
    }

    if plan.actions.is_empty() {
        return PbftFinalizationRuntimeState {
            finalization_status: plan.status,
            runtime_status: PbftFinalizationRuntimeStatus::ContractError,
            actions: Vec::new(),
            next_action_index: 0,
            last_action: None,
            failed_action: None,
            error_code: "PBFT_FINALIZE_RUNTIME_EMPTY_SCRIPT".to_string(),
        };
    }

    PbftFinalizationRuntimeState {
        finalization_status: plan.status,
        runtime_status: PbftFinalizationRuntimeStatus::Active,
        actions: plan.actions.clone(),
        next_action_index: 0,
        last_action: None,
        failed_action: None,
        error_code: String::new(),
    }
}

/// Limits recovery to actions justified by stored rows. A complete plan needs no action. An
/// unsafe recovery returns `RejectedPlan`.
pub fn start_pbft_finalization_resume_runtime(
    plan: &PbftFinalizationResumePlan,
) -> PbftFinalizationRuntimeState {
    if plan.complete && plan.replay_actions.is_empty() {
        return PbftFinalizationRuntimeState {
            finalization_status: PbftFinalizationStatus::Accepted,
            runtime_status: PbftFinalizationRuntimeStatus::Complete,
            actions: Vec::new(),
            next_action_index: 0,
            last_action: None,
            failed_action: None,
            error_code: String::new(),
        };
    }

    if plan.replay_actions.is_empty()
        || !matches!(
            plan.status,
            PbftFinalizationResumeStatus::NeedsDynamicLambdaPersistence
                | PbftFinalizationResumeStatus::NeedsFinalChainReplay
                | PbftFinalizationResumeStatus::NeedsExecutedStatusPersistence
        )
    {
        return PbftFinalizationRuntimeState {
            finalization_status: PbftFinalizationStatus::BlockAlreadyInChain,
            runtime_status: PbftFinalizationRuntimeStatus::RejectedPlan,
            actions: Vec::new(),
            next_action_index: 0,
            last_action: None,
            failed_action: None,
            error_code: if plan.error_code.is_empty() {
                "PBFT_FINALIZE_RESUME_RUNTIME_REJECTED_PLAN".to_string()
            } else {
                plan.error_code.clone()
            },
        };
    }

    PbftFinalizationRuntimeState {
        finalization_status: PbftFinalizationStatus::Accepted,
        runtime_status: PbftFinalizationRuntimeStatus::Active,
        actions: plan.replay_actions.clone(),
        next_action_index: 0,
        last_action: None,
        failed_action: None,
        error_code: String::new(),
    }
}

/// Returns the pending action. Once all actions finish, the next call reports completion. A
/// failed or completed session has no further action.
pub fn next_pbft_finalization_runtime_action(
    state: &PbftFinalizationRuntimeState,
) -> PbftFinalizationRuntimeStep {
    if state.runtime_status != PbftFinalizationRuntimeStatus::Active {
        return PbftFinalizationRuntimeStep {
            runtime_status: state.runtime_status,
            has_action: false,
            action: None,
            action_index: state.next_action_index,
            complete: state.runtime_status == PbftFinalizationRuntimeStatus::Complete,
            error_code: state.error_code.clone(),
        };
    }

    let action_index = state.next_action_index as usize;
    if action_index == state.actions.len() {
        return PbftFinalizationRuntimeStep {
            runtime_status: PbftFinalizationRuntimeStatus::Complete,
            has_action: false,
            action: None,
            action_index: state.next_action_index,
            complete: true,
            error_code: String::new(),
        };
    }

    let Some(action) = state.actions.get(action_index).copied() else {
        return PbftFinalizationRuntimeStep {
            runtime_status: PbftFinalizationRuntimeStatus::ContractError,
            has_action: false,
            action: None,
            action_index: state.next_action_index,
            complete: false,
            error_code: "PBFT_FINALIZE_RUNTIME_CURSOR_OUT_OF_RANGE".to_string(),
        };
    };

    PbftFinalizationRuntimeStep {
        runtime_status: PbftFinalizationRuntimeStatus::Active,
        has_action: true,
        action: Some(action),
        action_index: state.next_action_index,
        complete: false,
        error_code: String::new(),
    }
}

/// Checks the reported action against the pending action before advancing the cursor.
pub fn report_pbft_finalization_runtime_action(
    mut state: PbftFinalizationRuntimeState,
    result: PbftFinalizationRuntimeActionResult,
) -> PbftFinalizationRuntimeState {
    if state.runtime_status != PbftFinalizationRuntimeStatus::Active {
        state.runtime_status = PbftFinalizationRuntimeStatus::ContractError;
        state.failed_action = Some(result.action);
        if state.error_code.is_empty() {
            state.error_code = "PBFT_FINALIZE_RUNTIME_NOT_ACTIVE".to_string();
        }
        return state;
    }

    let step = next_pbft_finalization_runtime_action(&state);
    if step.runtime_status != PbftFinalizationRuntimeStatus::Active || !step.has_action {
        state.runtime_status = PbftFinalizationRuntimeStatus::ContractError;
        state.failed_action = Some(result.action);
        state.error_code = if step.error_code.is_empty() {
            "PBFT_FINALIZE_RUNTIME_NO_ACTION".to_string()
        } else {
            step.error_code
        };
        return state;
    }

    let expected_action = step
        .action
        .expect("active runtime step with has_action must carry action");
    if result.action != expected_action {
        state.runtime_status = PbftFinalizationRuntimeStatus::ActionMismatch;
        state.failed_action = Some(result.action);
        state.error_code = "PBFT_FINALIZE_RUNTIME_ACTION_MISMATCH".to_string();
        return state;
    }

    if !result.success {
        state.runtime_status = PbftFinalizationRuntimeStatus::ActionFailed;
        state.failed_action = Some(result.action);
        state.error_code = if result.error_code.is_empty() {
            "PBFT_FINALIZE_RUNTIME_ACTION_FAILED".to_string()
        } else {
            result.error_code
        };
        return state;
    }

    if !successful_runtime_action_status_is_valid(result.action, result.status) {
        state.runtime_status = PbftFinalizationRuntimeStatus::ActionFailed;
        state.failed_action = Some(result.action);
        state.error_code = if result.error_code.is_empty() {
            format!("PBFT_FINALIZE_RUNTIME_ACTION_STATUS_{}", result.status)
        } else {
            result.error_code
        };
        return state;
    }

    state.last_action = Some(result.action);
    state.next_action_index += 1;
    if state.next_action_index as usize == state.actions.len() {
        state.runtime_status = PbftFinalizationRuntimeStatus::Complete;
    }
    state
}

/// Storage actions use the apply status. All other actions must report zero even when the
/// success flag is set.
pub fn successful_runtime_action_status_is_valid(
    action: PbftFinalizationRuntimeAction,
    status: u8,
) -> bool {
    match action {
        PbftFinalizationRuntimeAction::ApplyPrimaryStorage
        | PbftFinalizationRuntimeAction::ApplyDynamicLambda
        | PbftFinalizationRuntimeAction::PersistExecutedStatus => {
            PbftFinalizedPeriodApplyStatus::from_u8(status).is_success()
        }
        _ => status == 0,
    }
}
