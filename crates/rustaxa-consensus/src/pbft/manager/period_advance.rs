//! Plans and validates the actions that advance the finalized period.

use super::*;

/// Effects to apply in order when advancing the period.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftManagerAdvancePeriodAction {
    /// Apply the delayed executed-block reset after waiting for finalization.
    ApplyExecutedBlockReset,
    /// Reset the current round timer.
    ResetCurrentRoundTimer,
    /// Reset reward-vote broadcast counters.
    ResetRewardVoteCounters,
    /// Reset the current period timer.
    ResetPeriodTimer,
    /// Update wallet eligibility after reset/wait-for-finalization.
    UpdateWalletEligibility,
}

impl PbftManagerAdvancePeriodAction {
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::ApplyExecutedBlockReset => 1,
            Self::ResetCurrentRoundTimer => 3,
            Self::ResetRewardVoteCounters => 4,
            Self::ResetPeriodTimer => 5,
            Self::UpdateWalletEligibility => 6,
        }
    }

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

/// Ordered effects required before publishing the new period.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftManagerAdvancePeriodPlan {
    /// Only an accepted plan may run.
    pub accepted: bool,
    /// PBFT chain size that was just finalized and should be used for cleanup.
    pub finalized_chain_size: u64,
    /// PBFT period after advancement.
    pub new_period: u64,
    /// Execute these effects in order.
    pub actions: Vec<PbftManagerAdvancePeriodAction>,
    /// Stable error code, empty on success.
    pub error_code: String,
}

/// Result of one period advancement action.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftManagerAdvancePeriodActionReport {
    /// Zero-based action position.
    pub action_index: u64,
    /// Must match the action at the supplied index.
    pub action: u8,
    /// Whether the action succeeded.
    pub succeeded: bool,
}

/// Stable validation status for one PBFT period-advance executor report.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftManagerAdvancePeriodActionReportStatus {
    /// The report matches the accepted plan and may advance the executor cursor.
    Accepted,
    /// The report references a rejected plan.
    PlanRejected,
    /// The reported action code is not part of the action enum.
    UnknownAction,
    /// The reported action index is outside the planned script.
    ActionIndexOutOfRange,
    /// The reported action does not match the planned action at that index.
    ActionMismatch,
    /// The action failed.
    ExecutorRejected,
}

impl PbftManagerAdvancePeriodActionReportStatus {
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
    /// Whether the action report is accepted by the script cursor.
    pub accepted: bool,
    pub status: PbftManagerAdvancePeriodActionReportStatus,
    /// Stable error code, empty on success.
    pub error_code: String,
}

/// Orders the effects that precede cleanup and publication of the new period.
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

/// Checks the reported action at the supplied zero-based position. The caller must confirm
/// all actions before publishing the new period.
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
