//! Plans and validates the actions that advance the finalized period.

use super::*;

/// Ordered effects for `PbftManager::advancePeriod`.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftManagerAdvancePeriodAction {
    /// Apply the delayed executed-block reset after waiting for finalization.
    ApplyExecutedBlockReset,
    /// Reset current-round timer in the compatibility shell.
    ResetCurrentRoundTimer,
    /// Reset reward-vote broadcast counters.
    ResetRewardVoteCounters,
    /// Reset current-period timer in the compatibility shell.
    ResetPeriodTimer,
    /// Update wallet eligibility after reset/wait-for-finalization.
    UpdateWalletEligibility,
}

impl PbftManagerAdvancePeriodAction {
    /// Stable bridge code for C++.
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::ApplyExecutedBlockReset => 1,
            Self::ResetCurrentRoundTimer => 3,
            Self::ResetRewardVoteCounters => 4,
            Self::ResetPeriodTimer => 5,
            Self::UpdateWalletEligibility => 6,
        }
    }

    /// Decodes a stable bridge code from C++.
    pub const fn from_u8(value: u8) -> Option<Self> {
        match value {
            1 => Some(Self::ApplyExecutedBlockReset),
            3 => Some(Self::ResetCurrentRoundTimer),
            4 => Some(Self::ResetRewardVoteCounters),
            5 => Some(Self::ResetPeriodTimer),
            6 => Some(Self::UpdateWalletEligibility),
            _ => None,
        }
    }
}

/// Facts for planning one PBFT manager period advance command.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftManagerAdvancePeriodFact {
    /// PBFT chain size after the just-finalized block was pushed.
    pub pbft_chain_size: u64,
    /// Existing reset-consensus transition fact for target round one.
    pub transition_fact: PbftManagerTransitionFact,
}

/// Rust-owned advance-period effect plan for the transitional C++ executor.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftManagerAdvancePeriodPlan {
    /// Whether C++ may execute the ordered effects.
    pub accepted: bool,
    /// PBFT chain size that was just finalized and should be used for cleanup.
    pub finalized_chain_size: u64,
    /// PBFT period after advancement.
    pub new_period: u64,
    /// Ordered effect script for the C++ executor.
    pub actions: Vec<PbftManagerAdvancePeriodAction>,
    /// Stable error code, empty on success.
    pub error_code: String,
}

/// Executor report for one Rust-planned PBFT period-advance action.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftManagerAdvancePeriodActionReport {
    /// Zero-based action position reported by the compatibility executor.
    pub action_index: u64,
    /// Stable action code that C++ claims to have executed.
    pub action: u8,
    /// Whether the compatibility executor completed the action successfully.
    pub succeeded: bool,
}

/// Stable validation status for one PBFT period-advance executor report.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftManagerAdvancePeriodActionReportStatus {
    /// The report matches the accepted Rust plan and may advance the executor cursor.
    Accepted,
    /// The report references a plan Rust already rejected.
    PlanRejected,
    /// The reported action code is not part of the Rust action enum.
    UnknownAction,
    /// The reported action index is outside the planned script.
    ActionIndexOutOfRange,
    /// The reported action does not match the planned action at that index.
    ActionMismatch,
    /// The compatibility executor reported action failure.
    ExecutorRejected,
}

impl PbftManagerAdvancePeriodActionReportStatus {
    /// Stable bridge code for C++.
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Accepted => 0,
            Self::PlanRejected => 1,
            Self::UnknownAction => 2,
            Self::ActionIndexOutOfRange => 3,
            Self::ActionMismatch => 4,
            Self::ExecutorRejected => 5,
        }
    }
}

/// Result of validating one PBFT period-advance executor report.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftManagerAdvancePeriodActionReportResult {
    /// Whether the action report is accepted by the Rust-owned script cursor.
    pub accepted: bool,
    /// Stable validation status for C++ logging and tests.
    pub status: PbftManagerAdvancePeriodActionReportStatus,
    /// Stable error code, empty on success.
    pub error_code: String,
}

/// Plans the ordered effects for advancing the PBFT manager period.
///
/// C++ remains the executor for timers, counters, wallet eligibility, and
/// logging. Rust owns the action order and period arithmetic; after those
/// external effects are reported, the application service atomically commits
/// vote/proposed-block cleanup and publishes the manager period.
pub fn plan_pbft_manager_advance_period_after_reset(
    pbft_chain_size: u64,
    reset_executed_block_follow_up: bool,
    reset_current_round_timer: bool,
) -> PbftManagerAdvancePeriodPlan {
    if pbft_chain_size == 0 {
        return PbftManagerAdvancePeriodPlan {
            accepted: false,
            finalized_chain_size: 0,
            new_period: 0,
            actions: Vec::new(),
            error_code: "PBFT_MANAGER_ADVANCE_PERIOD_EMPTY_CHAIN".to_string(),
        };
    }
    let mut actions = Vec::new();
    if reset_executed_block_follow_up {
        actions.push(PbftManagerAdvancePeriodAction::ApplyExecutedBlockReset);
    }
    if reset_current_round_timer {
        actions.push(PbftManagerAdvancePeriodAction::ResetCurrentRoundTimer);
    }
    actions.push(PbftManagerAdvancePeriodAction::ResetRewardVoteCounters);
    actions.push(PbftManagerAdvancePeriodAction::ResetPeriodTimer);
    actions.push(PbftManagerAdvancePeriodAction::UpdateWalletEligibility);

    let Some(new_period) = pbft_chain_size.checked_add(1) else {
        return rejected_advance_period_plan("PBFT_MANAGER_ADVANCE_PERIOD_OVERFLOW");
    };

    PbftManagerAdvancePeriodPlan {
        accepted: true,
        finalized_chain_size: pbft_chain_size,
        new_period,
        actions,
        error_code: String::new(),
    }
}

pub(super) fn rejected_advance_period_plan(error_code: &str) -> PbftManagerAdvancePeriodPlan {
    PbftManagerAdvancePeriodPlan {
        accepted: false,
        finalized_chain_size: 0,
        new_period: 0,
        actions: Vec::new(),
        error_code: error_code.to_string(),
    }
}

/// Validates one compatibility-executor report against a Rust period-advance plan.
///
/// Inputs:
/// - `plan`: accepted Rust-owned period-advance script.
/// - `report`: one C++ executor action result with zero-based script position.
///
/// Outputs:
/// - Accepted only when the plan is accepted, the action index is in range, the
///   reported action matches the Rust script at that index, and the executor
///   reports success.
///
/// Invariants and edge behavior:
/// - This helper is side-effect free. It intentionally does not mutate the
///   manager runtime period; callers must apply the final period commit only
///   after every planned action report has been accepted.
/// - Unknown action codes and out-of-order reports are rejected with stable
///   labels so the C++ shell cannot silently skip or reorder non-EVM
///   finalization cleanup effects.
pub fn validate_pbft_manager_advance_period_action_report(
    plan: &PbftManagerAdvancePeriodPlan,
    report: PbftManagerAdvancePeriodActionReport,
) -> PbftManagerAdvancePeriodActionReportResult {
    if !plan.accepted {
        return PbftManagerAdvancePeriodActionReportResult {
            accepted: false,
            status: PbftManagerAdvancePeriodActionReportStatus::PlanRejected,
            error_code: "PBFT_MANAGER_ADVANCE_PERIOD_REPORT_PLAN_REJECTED".to_string(),
        };
    }
    let Some(reported_action) = PbftManagerAdvancePeriodAction::from_u8(report.action) else {
        return PbftManagerAdvancePeriodActionReportResult {
            accepted: false,
            status: PbftManagerAdvancePeriodActionReportStatus::UnknownAction,
            error_code: "PBFT_MANAGER_ADVANCE_PERIOD_REPORT_UNKNOWN_ACTION".to_string(),
        };
    };
    let Ok(action_index) = usize::try_from(report.action_index) else {
        return PbftManagerAdvancePeriodActionReportResult {
            accepted: false,
            status: PbftManagerAdvancePeriodActionReportStatus::ActionIndexOutOfRange,
            error_code: "PBFT_MANAGER_ADVANCE_PERIOD_REPORT_INDEX_OVERFLOW".to_string(),
        };
    };
    let Some(expected_action) = plan.actions.get(action_index) else {
        return PbftManagerAdvancePeriodActionReportResult {
            accepted: false,
            status: PbftManagerAdvancePeriodActionReportStatus::ActionIndexOutOfRange,
            error_code: "PBFT_MANAGER_ADVANCE_PERIOD_REPORT_INDEX_OUT_OF_RANGE".to_string(),
        };
    };
    if *expected_action != reported_action {
        return PbftManagerAdvancePeriodActionReportResult {
            accepted: false,
            status: PbftManagerAdvancePeriodActionReportStatus::ActionMismatch,
            error_code: "PBFT_MANAGER_ADVANCE_PERIOD_REPORT_ACTION_MISMATCH".to_string(),
        };
    }
    if !report.succeeded {
        return PbftManagerAdvancePeriodActionReportResult {
            accepted: false,
            status: PbftManagerAdvancePeriodActionReportStatus::ExecutorRejected,
            error_code: "PBFT_MANAGER_ADVANCE_PERIOD_REPORT_EXECUTOR_REJECTED".to_string(),
        };
    }
    PbftManagerAdvancePeriodActionReportResult {
        accepted: true,
        status: PbftManagerAdvancePeriodActionReportStatus::Accepted,
        error_code: String::new(),
    }
}
