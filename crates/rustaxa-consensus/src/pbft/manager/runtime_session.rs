//! Runs the manager tick and accepts reports in protocol order.

use super::*;

/// One C++ action report for the Rust-owned PBFT manager runtime cursor.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftManagerRuntimeActionReport {
    /// Cursor returned by the previous session step.
    pub cursor: u32,
    /// Action that C++ executed.
    pub action: PbftManagerRuntimeAction,
    /// Whether the action call itself succeeded.
    pub success: bool,
    /// Stable action result code.
    pub result: PbftManagerRuntimeActionResultCode,
    /// `go_finish_state_` observed after `RunCertify`.
    pub go_finish_state: bool,
    /// `loop_back_finish_state_` observed after `RunSecondFinish`.
    pub loop_back_finish_state: bool,
    /// Current eligible-wallet state after the reported action.
    pub has_eligible_wallet: bool,
    /// Whether C++/VoteManager found a candidate new round for
    /// `TryAdvanceRound`.
    pub has_new_round: bool,
    /// Candidate new round reported for `TryAdvanceRound`, when present.
    pub new_round: u64,
    /// Optional error detail from the C++ executor.
    pub error_code: String,
}

/// One Rust-owned session step for C++ execution.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftManagerRuntimeSessionStep {
    /// Session status.
    pub status: PbftManagerRuntimeStatus,
    /// Cursor for the returned action.
    pub cursor: u32,
    /// Action to execute, if any.
    pub action: Option<PbftManagerRuntimeAction>,
    /// Whether `action` is valid.
    pub has_action: bool,
    /// Whether the session completed all actions.
    pub complete: bool,
    /// Whether C++ should restart the daemon loop immediately.
    pub restart_loop: bool,
    /// Whether this step carries a target round for a reset-consensus effect.
    pub has_target_round: bool,
    /// Target round for `ResetConsensus` when `has_target_round` is true.
    pub target_round: u64,
    /// Rust-planned sleep duration for sleep actions.
    pub sleep_ms: u64,
    /// Caller-local tick id.
    pub tick_id: u64,
    /// Stable error detail.
    pub error_code: String,
}

/// Stateful Rust cursor for one PBFT manager daemon tick.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftManagerRuntimeSession {
    /// Immutable tick facts.
    pub fact: PbftManagerRuntimeTickFact,
    /// Current session status.
    pub status: PbftManagerRuntimeStatus,
    /// Pending actions that have not yet been handed to C++.
    pub pending: VecDeque<PbftManagerRuntimeAction>,
    /// Cursor of the next action.
    pub cursor: u32,
    /// Completed restart-loop signal.
    pub restart_loop: bool,
    /// Target round attached to a pending `ResetConsensus` action.
    pub reset_target_round: Option<u64>,
    /// Stable error detail.
    pub error_code: String,
}

fn reject_session(fact: PbftManagerRuntimeTickFact, error_code: &str) -> PbftManagerRuntimeSession {
    PbftManagerRuntimeSession {
        fact,
        status: PbftManagerRuntimeStatus::RejectedTick,
        pending: VecDeque::new(),
        cursor: 0,
        restart_loop: false,
        reset_target_round: None,
        error_code: error_code.to_string(),
    }
}

fn append_state_script(
    actions: &mut VecDeque<PbftManagerRuntimeAction>,
    state: PbftManagerRuntimeStateCode,
) {
    match state {
        PbftManagerRuntimeStateCode::ValueProposal => {
            actions.push_back(PbftManagerRuntimeAction::RunValueProposal);
            actions.push_back(PbftManagerRuntimeAction::TransitionToFilter);
            actions.push_back(PbftManagerRuntimeAction::SleepUntilNextStep);
        }
        PbftManagerRuntimeStateCode::Filter => {
            // A restarted tick can see Filter before its transition tick slept.
            actions.push_back(PbftManagerRuntimeAction::SleepUntilNextStep);
            actions.push_back(PbftManagerRuntimeAction::RunFilter);
            actions.push_back(PbftManagerRuntimeAction::TransitionToCertify);
            actions.push_back(PbftManagerRuntimeAction::SleepUntilNextStep);
        }
        PbftManagerRuntimeStateCode::Certify => {
            actions.push_back(PbftManagerRuntimeAction::RunCertify);
        }
        PbftManagerRuntimeStateCode::Finish => {
            actions.push_back(PbftManagerRuntimeAction::RunFirstFinish);
            actions.push_back(PbftManagerRuntimeAction::TransitionToFinishPolling);
            actions.push_back(PbftManagerRuntimeAction::SleepUntilNextStep);
        }
        PbftManagerRuntimeStateCode::FinishPolling => {
            actions.push_back(PbftManagerRuntimeAction::RunSecondFinish);
        }
        PbftManagerRuntimeStateCode::Unknown => {}
    }
}

/// Creates a Rust-owned PBFT manager runtime session for one daemon tick.
pub fn create_pbft_manager_runtime_session(
    fact: PbftManagerRuntimeTickFact,
) -> PbftManagerRuntimeSession {
    if fact.state == PbftManagerRuntimeStateCode::Unknown {
        return reject_session(fact, "PBFT_MANAGER_RUNTIME_UNKNOWN_STATE");
    }

    if fact.period == 0 || fact.round == 0 || fact.step == 0 {
        return reject_session(fact, "PBFT_MANAGER_RUNTIME_INVALID_CURSOR");
    }

    let mut pending = VecDeque::new();
    pending.push_back(PbftManagerRuntimeAction::ProcessSyncedPbftBlocks);
    if fact.network_available && !fact.network_pbft_syncing {
        pending.push_back(PbftManagerRuntimeAction::MaybeBroadcastVotes);
        pending.push_back(PbftManagerRuntimeAction::TryPushCertVotesBlock);
    }
    pending.push_back(PbftManagerRuntimeAction::TryAdvanceRound);

    PbftManagerRuntimeSession {
        fact,
        status: PbftManagerRuntimeStatus::Active,
        pending,
        cursor: 0,
        restart_loop: false,
        reset_target_round: None,
        error_code: String::new(),
    }
}

/// Returns the next action for a PBFT manager runtime session.
pub fn next_pbft_manager_runtime_action(
    session: &PbftManagerRuntimeSession,
) -> PbftManagerRuntimeSessionStep {
    if session.status != PbftManagerRuntimeStatus::Active {
        return PbftManagerRuntimeSessionStep {
            status: session.status,
            cursor: session.cursor,
            action: None,
            has_action: false,
            complete: session.status == PbftManagerRuntimeStatus::Complete,
            restart_loop: session.restart_loop,
            has_target_round: false,
            target_round: 0,
            sleep_ms: 0,
            tick_id: session.fact.tick_id,
            error_code: session.error_code.clone(),
        };
    }

    match session.pending.front().copied() {
        Some(action) => {
            let target_round = if action == PbftManagerRuntimeAction::ResetConsensus {
                session.reset_target_round.unwrap_or(0)
            } else {
                0
            };
            PbftManagerRuntimeSessionStep {
                status: PbftManagerRuntimeStatus::Active,
                cursor: session.cursor,
                action: Some(action),
                has_action: true,
                complete: false,
                restart_loop: false,
                has_target_round: action == PbftManagerRuntimeAction::ResetConsensus,
                target_round,
                sleep_ms: if action == PbftManagerRuntimeAction::SleepIneligiblePollingInterval {
                    session.fact.polling_interval_ms
                } else {
                    0
                },
                tick_id: session.fact.tick_id,
                error_code: String::new(),
            }
        }
        None => PbftManagerRuntimeSessionStep {
            status: PbftManagerRuntimeStatus::Complete,
            cursor: session.cursor,
            action: None,
            has_action: false,
            complete: true,
            restart_loop: session.restart_loop,
            has_target_round: false,
            target_round: 0,
            sleep_ms: 0,
            tick_id: session.fact.tick_id,
            error_code: String::new(),
        },
    }
}

fn fail_session(
    mut session: PbftManagerRuntimeSession,
    status: PbftManagerRuntimeStatus,
    error_code: String,
) -> PbftManagerRuntimeSession {
    session.status = status;
    session.pending.clear();
    session.reset_target_round = None;
    session.error_code = error_code;
    session
}

fn report_error(report: &PbftManagerRuntimeActionReport, fallback: &str) -> String {
    if report.error_code.is_empty() {
        fallback.to_string()
    } else {
        report.error_code.clone()
    }
}

fn valid_action_result(
    action: PbftManagerRuntimeAction,
    result: PbftManagerRuntimeActionResultCode,
) -> bool {
    match action {
        PbftManagerRuntimeAction::TryPushCertVotesBlock => matches!(
            result,
            PbftManagerRuntimeActionResultCode::NoProgressContinue
                | PbftManagerRuntimeActionResultCode::ProgressRestartLoop
        ),
        PbftManagerRuntimeAction::TryAdvanceRound => {
            result == PbftManagerRuntimeActionResultCode::NoProgressContinue
        }
        PbftManagerRuntimeAction::ResetConsensus => {
            result == PbftManagerRuntimeActionResultCode::TransitionApplied
        }
        PbftManagerRuntimeAction::TransitionToFilter
        | PbftManagerRuntimeAction::TransitionToCertify
        | PbftManagerRuntimeAction::TransitionToFinish
        | PbftManagerRuntimeAction::TransitionToFinishPolling
        | PbftManagerRuntimeAction::LoopBackFinish => {
            result == PbftManagerRuntimeActionResultCode::TransitionApplied
        }
        PbftManagerRuntimeAction::SleepIneligiblePollingInterval
        | PbftManagerRuntimeAction::DelayCertifyPoll
        | PbftManagerRuntimeAction::DelayFinishPoll
        | PbftManagerRuntimeAction::SleepUntilNextStep => {
            result == PbftManagerRuntimeActionResultCode::SleepApplied
        }
        PbftManagerRuntimeAction::ProcessSyncedPbftBlocks => matches!(
            result,
            PbftManagerRuntimeActionResultCode::StateActionDone
                | PbftManagerRuntimeActionResultCode::ProgressRestartLoop
        ),
        PbftManagerRuntimeAction::MaybeBroadcastVotes
        | PbftManagerRuntimeAction::RunValueProposal
        | PbftManagerRuntimeAction::RunFilter
        | PbftManagerRuntimeAction::RunCertify
        | PbftManagerRuntimeAction::RunFirstFinish
        | PbftManagerRuntimeAction::RunSecondFinish => {
            result == PbftManagerRuntimeActionResultCode::StateActionDone
        }
        PbftManagerRuntimeAction::Unknown => false,
    }
}

/// Reports a C++-executed manager action and advances the Rust cursor.
pub fn report_pbft_manager_runtime_action(
    mut session: PbftManagerRuntimeSession,
    report: PbftManagerRuntimeActionReport,
) -> PbftManagerRuntimeSession {
    if session.status != PbftManagerRuntimeStatus::Active {
        return fail_session(
            session,
            PbftManagerRuntimeStatus::ContractError,
            "PBFT_MANAGER_RUNTIME_NOT_ACTIVE".to_string(),
        );
    }

    if report.cursor != session.cursor {
        return fail_session(
            session,
            PbftManagerRuntimeStatus::ActionMismatch,
            "PBFT_MANAGER_RUNTIME_CURSOR_MISMATCH".to_string(),
        );
    }

    let Some(expected_action) = session.pending.pop_front() else {
        return fail_session(
            session,
            PbftManagerRuntimeStatus::ContractError,
            "PBFT_MANAGER_RUNTIME_MISSING_ACTION".to_string(),
        );
    };

    if report.action != expected_action {
        return fail_session(
            session,
            PbftManagerRuntimeStatus::ActionMismatch,
            "PBFT_MANAGER_RUNTIME_ACTION_MISMATCH".to_string(),
        );
    }

    if !report.success || report.result == PbftManagerRuntimeActionResultCode::ExecutorError {
        return fail_session(
            session,
            PbftManagerRuntimeStatus::ActionFailed,
            report_error(&report, "PBFT_MANAGER_RUNTIME_ACTION_FAILED"),
        );
    }

    if !valid_action_result(expected_action, report.result) {
        return fail_session(
            session,
            PbftManagerRuntimeStatus::InvalidReport,
            "PBFT_MANAGER_RUNTIME_RESULT_MISMATCH".to_string(),
        );
    }

    match expected_action {
        PbftManagerRuntimeAction::TryPushCertVotesBlock
        | PbftManagerRuntimeAction::ProcessSyncedPbftBlocks => {
            if report.result == PbftManagerRuntimeActionResultCode::ProgressRestartLoop {
                session.status = PbftManagerRuntimeStatus::Complete;
                session.pending.clear();
                session.restart_loop = true;
                session.cursor = session.cursor.saturating_add(1);
                return session;
            }
        }
        PbftManagerRuntimeAction::TryAdvanceRound => {
            let advance_plan = plan_pbft_manager_advance_round(PbftManagerAdvanceRoundFact {
                period: session.fact.period,
                current_round: session.fact.round,
                has_new_round: report.has_new_round,
                new_round: report.new_round,
            });
            if advance_plan.status != PbftManagerTransitionStatus::Ready {
                return fail_session(
                    session,
                    PbftManagerRuntimeStatus::InvalidReport,
                    advance_plan.error_code,
                );
            }
            if advance_plan.should_advance {
                session.reset_target_round = Some(advance_plan.target_round);
                session
                    .pending
                    .push_front(PbftManagerRuntimeAction::ResetConsensus);
            } else if report.has_eligible_wallet {
                append_state_script(&mut session.pending, session.fact.state);
            } else {
                session
                    .pending
                    .push_back(PbftManagerRuntimeAction::SleepIneligiblePollingInterval);
            }
        }
        PbftManagerRuntimeAction::ResetConsensus => {
            session.status = PbftManagerRuntimeStatus::Complete;
            session.pending.clear();
            session.reset_target_round = None;
            session.restart_loop = true;
            session.cursor = session.cursor.saturating_add(1);
            return session;
        }
        PbftManagerRuntimeAction::SleepIneligiblePollingInterval => {
            if report.result != PbftManagerRuntimeActionResultCode::SleepApplied {
                return fail_session(
                    session,
                    PbftManagerRuntimeStatus::InvalidReport,
                    "PBFT_MANAGER_RUNTIME_INELIGIBLE_SLEEP_REPORT_MISMATCH".to_string(),
                );
            }
            session.status = PbftManagerRuntimeStatus::Complete;
            session.pending.clear();
            session.restart_loop = true;
            session.cursor = session.cursor.saturating_add(1);
            return session;
        }
        PbftManagerRuntimeAction::RunCertify => {
            if report.go_finish_state {
                session
                    .pending
                    .push_front(PbftManagerRuntimeAction::SleepUntilNextStep);
                session
                    .pending
                    .push_front(PbftManagerRuntimeAction::TransitionToFinish);
            } else {
                session
                    .pending
                    .push_front(PbftManagerRuntimeAction::SleepUntilNextStep);
                session
                    .pending
                    .push_front(PbftManagerRuntimeAction::DelayCertifyPoll);
            }
        }
        PbftManagerRuntimeAction::RunSecondFinish => {
            if report.loop_back_finish_state {
                session
                    .pending
                    .push_front(PbftManagerRuntimeAction::SleepUntilNextStep);
                session
                    .pending
                    .push_front(PbftManagerRuntimeAction::LoopBackFinish);
            } else {
                session
                    .pending
                    .push_front(PbftManagerRuntimeAction::SleepUntilNextStep);
                session
                    .pending
                    .push_front(PbftManagerRuntimeAction::DelayFinishPoll);
            }
        }
        _ => {}
    }

    session.cursor = session.cursor.saturating_add(1);
    if session.pending.is_empty() {
        session.status = PbftManagerRuntimeStatus::Complete;
    }
    session
}

/// Marks a PBFT manager runtime session as aborted.
pub fn abort_pbft_manager_runtime_session(
    mut session: PbftManagerRuntimeSession,
) -> PbftManagerRuntimeSession {
    session.status = PbftManagerRuntimeStatus::ContractError;
    session.pending.clear();
    session.restart_loop = false;
    session.reset_target_round = None;
    session.error_code = "PBFT_MANAGER_RUNTIME_ABORTED".to_string();
    session
}
