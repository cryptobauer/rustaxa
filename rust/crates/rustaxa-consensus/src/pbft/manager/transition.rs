//! Plans round progress, timing changes, and lifecycle transitions.

use super::*;

/// C++-originated facts for deciding whether PBFT can advance to a new round.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftManagerAdvanceRoundFact {
    /// Current PBFT period.
    pub period: u64,
    /// Current PBFT round.
    pub current_round: u64,
    /// Whether C++/VoteManager found a candidate new round.
    pub has_new_round: bool,
    /// Candidate new round when present.
    pub new_round: u64,
}

/// Side-effect-free plan for PBFT round advancement.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftManagerAdvanceRoundPlan {
    /// Planning status.
    pub status: PbftManagerTransitionStatus,
    /// Whether C++ should apply a reset transition to `target_round`.
    pub should_advance: bool,
    /// Planned target round when `should_advance` is true.
    pub target_round: u64,
    /// Stable error detail for rejected facts.
    pub error_code: String,
}

pub(super) fn reject_transition_plan(
    status: PbftManagerTransitionStatus,
    kind: PbftManagerTransitionKind,
    error_code: &str,
) -> PbftManagerTransitionPlan {
    PbftManagerTransitionPlan {
        status,
        kind,
        new_state: PbftManagerRuntimeStateCode::Unknown,
        new_round: 0,
        new_step: 0,
        current_round_lambda_ms: 0,
        next_step_time_ms: 0,
        persist_round: false,
        persist_step: false,
        reset_next_voted_statuses: false,
        remove_cert_voted_block: false,
        clear_own_votes: false,
        clear_broadcasted_votes: false,
        reset_broadcast_counters: false,
        reset_executed_block_status: false,
        reset_current_round_start: false,
        reset_second_finish_start: false,
        print_cert_step_info: false,
        print_second_finish_step_info: false,
        error_code: error_code.to_string(),
    }
}

fn transition_base_plan(
    fact: &PbftManagerTransitionFact,
    new_state: PbftManagerRuntimeStateCode,
    new_round: u64,
    new_step: u64,
    current_round_lambda_ms: u64,
    next_step_time_ms: u64,
) -> PbftManagerTransitionPlan {
    PbftManagerTransitionPlan {
        status: PbftManagerTransitionStatus::Ready,
        kind: fact.kind,
        new_state,
        new_round,
        new_step,
        current_round_lambda_ms,
        next_step_time_ms,
        persist_round: false,
        persist_step: true,
        reset_next_voted_statuses: false,
        remove_cert_voted_block: false,
        clear_own_votes: false,
        clear_broadcasted_votes: false,
        reset_broadcast_counters: false,
        reset_executed_block_status: false,
        reset_current_round_start: false,
        reset_second_finish_start: false,
        print_cert_step_info: false,
        print_second_finish_step_info: false,
        error_code: String::new(),
    }
}

fn planned_lambda_for_step(fact: &PbftManagerTransitionFact, new_step: u64) -> u64 {
    if new_step >= fact.max_steps && new_step % 2 == 1 {
        let mut lambda = if new_step == fact.max_steps {
            fact.default_lambda_ms
        } else {
            fact.current_round_lambda_ms
        };
        let catch_up_delay = fact.max_steps.saturating_sub(4);
        if fact.network_next_voting_step > new_step
            && fact.network_next_voting_step - new_step >= catch_up_delay
        {
            fact.default_lambda_ms
        } else if lambda < fact.max_exponential_lambda_ms {
            lambda = lambda.saturating_mul(2).min(fact.max_exponential_lambda_ms);
            lambda
        } else {
            lambda
        }
    } else {
        fact.current_round_lambda_ms
    }
}

fn validate_transition_fact(fact: &PbftManagerTransitionFact) -> Option<&'static str> {
    if fact.kind == PbftManagerTransitionKind::Unknown {
        return Some("PBFT_MANAGER_TRANSITION_UNKNOWN_KIND");
    }
    if fact.period == 0 || fact.round == 0 || fact.step == 0 {
        return Some("PBFT_MANAGER_TRANSITION_INVALID_CURSOR");
    }
    if fact.current_round_lambda_ms == 0
        || fact.default_lambda_ms == 0
        || fact.max_exponential_lambda_ms == 0
        || fact.max_steps == 0
    {
        return Some("PBFT_MANAGER_TRANSITION_INVALID_TIMING_FACTS");
    }
    if fact.kind == PbftManagerTransitionKind::ResetConsensus && fact.target_round == 0 {
        return Some("PBFT_MANAGER_TRANSITION_INVALID_TARGET_ROUND");
    }
    None
}

/// Plans one PBFT manager cursor/status transition from explicit protocol facts.
///
/// The plan is side-effect-free. It owns the deterministic state/round/step,
/// lambda, next-step timing, and manager-status reset decisions. C++ consumes
/// the plan as an executor by persisting fields, updating live compatibility
/// state, clearing sidecars, and setting timestamps.
pub fn plan_pbft_manager_transition(fact: PbftManagerTransitionFact) -> PbftManagerTransitionPlan {
    let deadline_ms = fact.deadline_ms;
    plan_with_deadline(fact, |_| deadline_ms)
}

pub(super) fn plan_with_deadline(
    fact: PbftManagerTransitionFact,
    finish_deadline_ms: impl FnOnce(u64) -> u64,
) -> PbftManagerTransitionPlan {
    if let Some(error) = validate_transition_fact(&fact) {
        let status = if fact.kind == PbftManagerTransitionKind::Unknown {
            PbftManagerTransitionStatus::InvalidKind
        } else {
            PbftManagerTransitionStatus::InvalidFact
        };
        return reject_transition_plan(status, fact.kind, error);
    }

    match fact.kind {
        PbftManagerTransitionKind::ResetConsensus => {
            let lambda = if fact.cacti_hardfork {
                fact.target_round_lambda_ms
            } else {
                fact.default_lambda_ms
            };
            if lambda == 0 {
                return reject_transition_plan(
                    PbftManagerTransitionStatus::InvalidFact,
                    fact.kind,
                    "PBFT_MANAGER_TRANSITION_INVALID_RESET_LAMBDA",
                );
            }
            let mut plan = transition_base_plan(
                &fact,
                PbftManagerRuntimeStateCode::ValueProposal,
                fact.target_round,
                1,
                lambda,
                fact.next_step_time_ms,
            );
            plan.persist_round = true;
            plan.reset_next_voted_statuses = true;
            plan.remove_cert_voted_block = fact.has_cert_voted_block;
            plan.clear_own_votes = true;
            plan.clear_broadcasted_votes = true;
            plan.reset_broadcast_counters = true;
            plan.reset_executed_block_status = fact.executed_pbft_block;
            plan.reset_current_round_start = true;
            plan
        }
        PbftManagerTransitionKind::ToFilter => {
            let new_step = fact.step.saturating_add(1);
            let lambda = planned_lambda_for_step(&fact, new_step);
            transition_base_plan(
                &fact,
                PbftManagerRuntimeStateCode::Filter,
                fact.round,
                new_step,
                lambda,
                lambda.saturating_mul(2),
            )
        }
        PbftManagerTransitionKind::ToCertify => {
            let new_step = fact.step.saturating_add(1);
            let lambda = planned_lambda_for_step(&fact, new_step);
            let mut plan = transition_base_plan(
                &fact,
                PbftManagerRuntimeStateCode::Certify,
                fact.round,
                new_step,
                lambda,
                lambda.saturating_mul(2),
            );
            plan.print_cert_step_info = true;
            plan
        }
        PbftManagerTransitionKind::ToFinish => {
            let new_step = fact.step.saturating_add(1);
            let lambda = planned_lambda_for_step(&fact, new_step);
            transition_base_plan(
                &fact,
                PbftManagerRuntimeStateCode::Finish,
                fact.round,
                new_step,
                lambda,
                finish_deadline_ms(lambda),
            )
        }
        PbftManagerTransitionKind::ToFinishPolling => {
            let new_step = fact.step.saturating_add(1);
            let lambda = planned_lambda_for_step(&fact, new_step);
            let mut plan = transition_base_plan(
                &fact,
                PbftManagerRuntimeStateCode::FinishPolling,
                fact.round,
                new_step,
                lambda,
                fact.next_step_time_ms
                    .saturating_add(fact.polling_interval_ms),
            );
            plan.reset_next_voted_statuses = true;
            plan.reset_second_finish_start = true;
            plan.print_second_finish_step_info = true;
            plan
        }
        PbftManagerTransitionKind::LoopBackFinish => {
            let new_step = fact.step.saturating_add(1);
            let lambda = planned_lambda_for_step(&fact, new_step);
            let mut plan = transition_base_plan(
                &fact,
                PbftManagerRuntimeStateCode::Finish,
                fact.round,
                new_step,
                lambda,
                fact.next_step_time_ms
                    .saturating_add(fact.polling_interval_ms),
            );
            plan.reset_next_voted_statuses = true;
            plan
        }
        PbftManagerTransitionKind::DelayCertifyPoll => {
            let mut plan = transition_base_plan(
                &fact,
                PbftManagerRuntimeStateCode::Certify,
                fact.round,
                fact.step,
                fact.current_round_lambda_ms,
                fact.next_step_time_ms
                    .saturating_add(fact.polling_interval_ms),
            );
            plan.persist_step = false;
            plan
        }
        PbftManagerTransitionKind::DelayFinishPoll => {
            let mut plan = transition_base_plan(
                &fact,
                PbftManagerRuntimeStateCode::FinishPolling,
                fact.round,
                fact.step,
                fact.current_round_lambda_ms,
                fact.next_step_time_ms
                    .saturating_add(fact.polling_interval_ms),
            );
            plan.persist_step = false;
            plan
        }
        PbftManagerTransitionKind::Unknown => unreachable!("unknown transition rejected above"),
    }
}

/// Plans whether a PBFT manager round-advance candidate should reset consensus.
///
/// C++ still sources the candidate from the VoteManager/verified-votes runtime,
/// but Rust validates the protocol condition that advancement requires a
/// strictly greater round before C++ applies the reset transition.
pub fn plan_pbft_manager_advance_round(
    fact: PbftManagerAdvanceRoundFact,
) -> PbftManagerAdvanceRoundPlan {
    if fact.period == 0 || fact.current_round == 0 {
        return PbftManagerAdvanceRoundPlan {
            status: PbftManagerTransitionStatus::InvalidFact,
            should_advance: false,
            target_round: 0,
            error_code: "PBFT_MANAGER_ADVANCE_ROUND_INVALID_CURSOR".to_string(),
        };
    }
    if !fact.has_new_round {
        return PbftManagerAdvanceRoundPlan {
            status: PbftManagerTransitionStatus::Ready,
            should_advance: false,
            target_round: 0,
            error_code: String::new(),
        };
    }
    if fact.new_round <= fact.current_round {
        return PbftManagerAdvanceRoundPlan {
            status: PbftManagerTransitionStatus::InvalidFact,
            should_advance: false,
            target_round: 0,
            error_code: "PBFT_MANAGER_ADVANCE_ROUND_NON_INCREASING_ROUND".to_string(),
        };
    }
    PbftManagerAdvanceRoundPlan {
        status: PbftManagerTransitionStatus::Ready,
        should_advance: true,
        target_round: fact.new_round,
        error_code: String::new(),
    }
}
