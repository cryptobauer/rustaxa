//! Orders finalization actions and validates reports as the cursor advances.

use super::*;

/// Ordered runtime-side actions for an accepted PBFT finalization path.
///
/// These actions are stable bridge codes. They describe the sequence the C++
/// shim must still execute while ownership is split between Rust-planned
/// persistence and legacy live objects. The list is intentionally explicit so
/// each side effect can be migrated to Rust one action at a time without hiding
/// a legacy fallback.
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
    /// Apply dynamic-lambda live state from the Rust dynamic-lambda planner.
    ApplyDynamicLambda,
    /// Dispatch final-chain finalization for the accepted period.
    FinalizeFinalChain,
    /// Persist the executed-PBFT status after final-chain dispatch.
    PersistExecutedStatus,
    /// Mark the live PBFT manager as having executed the block.
    SetExecutedFlag,
    /// Advance the PBFT manager period.
    AdvancePeriod,
    /// Terminal marker reserved for future fully Rust-owned runtimes.
    Complete,
    /// Commit the live sortition runtime after primary storage has succeeded.
    CommitSortitionRuntime,
    /// Run pillar post-processing after the PBFT period has advanced.
    ProcessPillarBlock,
}

/// Ordered runtime plan derived from an already accepted finalization intent.
///
/// Inputs are the accepted/rejected finalization intent. Outputs are bridge
/// action codes in the order the mixed Rust/C++ runtime must execute them. A
/// rejected intent returns no actions and preserves the rejection status.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftFinalizationRuntimePlan {
    /// True when the candidate should execute finalization side effects.
    pub finalize_block: bool,
    /// Finalization planner status carried through for telemetry.
    pub status: PbftFinalizationStatus,
    /// Ordered side-effect actions for the shim executor.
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
    /// Caller reported an action that does not match the next Rust-planned action.
    ActionMismatch,
    /// Caller reported that the planned action failed.
    ActionFailed,
    /// Runtime state is internally inconsistent.
    ContractError,
    /// Unknown status code decoded from a bridge value.
    Unknown,
}

impl PbftFinalizationRuntimeStatus {
    /// Stable bridge code for C++.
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

/// Stateful Rust-owned PBFT finalization runtime script.
///
/// C++ owns live side effects for now, but Rust owns the action cursor and
/// validates that the shim reports each side effect in the planned order.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftFinalizationRuntimeState {
    /// Finalization candidate status carried from the intent planner.
    pub finalization_status: PbftFinalizationStatus,
    /// Runtime executor status.
    pub runtime_status: PbftFinalizationRuntimeStatus,
    /// Ordered side-effect script.
    pub actions: Vec<PbftFinalizationRuntimeAction>,
    /// Index of the next action Rust expects C++ to execute.
    pub next_action_index: u32,
    /// Last successfully reported action, if any.
    pub last_action: Option<PbftFinalizationRuntimeAction>,
    /// Failed or mismatched action, if any.
    pub failed_action: Option<PbftFinalizationRuntimeAction>,
    /// Stable bridge-visible error code for terminal failures.
    pub error_code: String,
}

/// Next runtime action requested by Rust.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftFinalizationRuntimeStep {
    /// Runtime executor status at the time of the request.
    pub runtime_status: PbftFinalizationRuntimeStatus,
    /// True when `action` is populated and should be executed by C++.
    pub has_action: bool,
    /// Action that C++ should execute next.
    pub action: Option<PbftFinalizationRuntimeAction>,
    /// Index of `action` in the runtime script.
    pub action_index: u32,
    /// True when the runtime has completed all actions.
    pub complete: bool,
    /// Stable bridge-visible error code for terminal failures.
    pub error_code: String,
}

/// Result reported by C++ after executing one runtime action.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftFinalizationRuntimeActionResult {
    /// Action C++ believes it just executed.
    pub action: PbftFinalizationRuntimeAction,
    /// Whether the action completed successfully.
    pub success: bool,
    /// Stable action-specific status reported by the executor.
    ///
    /// Storage actions must report a successful finalized-period apply status.
    /// Non-storage actions must report zero on success. Failed actions may use
    /// any non-zero status as diagnostic payload through `error_code`.
    pub status: u8,
    /// Optional stable error code supplied by the C++ executor.
    pub error_code: String,
}

/// Builds the ordered runtime action script for a finalization intent.
///
/// The function is side-effect-free and deliberately mirrors the current shim
/// executor order. Rejected plans produce no actions so callers cannot
/// accidentally perform partial finalization from a failed candidate decision.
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

/// Starts a Rust-owned runtime executor from a durable resume plan.
///
/// The resume executor shares the normal finalization cursor/report contract,
/// but its action list is restricted to replay actions derived from durable
/// storage facts. Complete resume plans return a completed runtime with no
/// action. Rejected or unsafe resume classifications return `RejectedPlan` so
/// C++ cannot accidentally execute ambiguous live side effects. Dynamic-lambda,
/// FinalChain, and executed-status gaps are replayable because their storage
/// need is fully derived from durable finalized-period facts and each executor
/// action still reports back through the cursor-checked runtime.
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

/// Returns the next Rust-planned PBFT finalization action.
///
/// A completed or failed runtime returns no action and carries the terminal
/// status/error. An active runtime that has consumed every action transitions to
/// `Complete` at the returned step boundary.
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

/// Advances the PBFT finalization runtime after C++ executes one action.
///
/// The reported action must exactly match the next Rust-planned action. Failed
/// actions put the runtime into a terminal `ActionFailed` state; mismatches put
/// it into `ActionMismatch`. Successful reports advance the cursor and mark the
/// runtime complete when the final action has been reported.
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

/// Returns whether a successful executor report status is acceptable for the
/// Rust-owned finalization runtime action.
///
/// Storage actions report finalized-period apply statuses because Rust owns the
/// storage batch result contract. Non-storage executor effects report `0` on
/// success; any non-zero value is treated as a failed action even if the
/// temporary C++ executor incorrectly marks the report successful.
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
