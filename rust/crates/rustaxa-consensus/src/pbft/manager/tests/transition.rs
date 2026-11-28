//! Checks runtime phase and round transitions.

use super::*;

#[test]
fn transition_planner_selects_phase_targets_and_timing() {
    let filter = plan_pbft_manager_transition(transition_fact(PbftManagerTransitionKind::ToFilter));
    assert_eq!(filter.status, PbftManagerTransitionStatus::Ready);
    assert_eq!(filter.new_state, PbftManagerRuntimeStateCode::Filter);
    assert_eq!(filter.new_round, 2);
    assert_eq!(filter.new_step, 4);
    assert_eq!(filter.current_round_lambda_ms, 100);
    assert_eq!(filter.next_step_time_ms, 200);
    assert!(filter.persist_step);

    let certify =
        plan_pbft_manager_transition(transition_fact(PbftManagerTransitionKind::ToCertify));
    assert_eq!(certify.new_state, PbftManagerRuntimeStateCode::Certify);
    assert!(certify.print_cert_step_info);

    let finish = plan_pbft_manager_transition(transition_fact(PbftManagerTransitionKind::ToFinish));
    assert_eq!(finish.new_state, PbftManagerRuntimeStateCode::Finish);
    assert_eq!(finish.next_step_time_ms, 1_000);

    let finish_polling =
        plan_pbft_manager_transition(transition_fact(PbftManagerTransitionKind::ToFinishPolling));
    assert_eq!(
        finish_polling.new_state,
        PbftManagerRuntimeStateCode::FinishPolling
    );
    assert_eq!(finish_polling.next_step_time_ms, 1_000);
    assert!(finish_polling.reset_next_voted_statuses);
    assert!(finish_polling.reset_second_finish_start);
    assert!(finish_polling.print_second_finish_step_info);

    let delay_certify =
        plan_pbft_manager_transition(transition_fact(PbftManagerTransitionKind::DelayCertifyPoll));
    assert_eq!(
        delay_certify.new_state,
        PbftManagerRuntimeStateCode::Certify
    );
    assert_eq!(delay_certify.new_step, 3);
    assert_eq!(delay_certify.next_step_time_ms, 1_000);
    assert!(!delay_certify.persist_step);

    let delay_finish =
        plan_pbft_manager_transition(transition_fact(PbftManagerTransitionKind::DelayFinishPoll));
    assert_eq!(
        delay_finish.new_state,
        PbftManagerRuntimeStateCode::FinishPolling
    );
    assert_eq!(delay_finish.new_step, 3);
    assert_eq!(delay_finish.next_step_time_ms, 1_000);
    assert!(!delay_finish.persist_step);
}

#[test]
fn transition_planner_selects_reset_effects() {
    let reset =
        plan_pbft_manager_transition(transition_fact(PbftManagerTransitionKind::ResetConsensus));
    assert_eq!(reset.status, PbftManagerTransitionStatus::Ready);
    assert_eq!(reset.new_state, PbftManagerRuntimeStateCode::ValueProposal);
    assert_eq!(reset.new_round, 4);
    assert_eq!(reset.new_step, 1);
    assert_eq!(reset.current_round_lambda_ms, 400);
    assert!(reset.persist_round);
    assert!(reset.persist_step);
    assert!(reset.reset_next_voted_statuses);
    assert!(reset.remove_cert_voted_block);
    assert!(reset.clear_own_votes);
    assert!(reset.clear_broadcasted_votes);
    assert!(reset.reset_broadcast_counters);
    assert!(reset.reset_executed_block_status);
    assert!(reset.reset_current_round_start);
}

#[test]
fn transition_planner_applies_finish_loopback_and_lambda_backoff() {
    let mut fact = transition_fact(PbftManagerTransitionKind::LoopBackFinish);
    fact.step = 12;
    fact.current_round_lambda_ms = 100;
    fact.next_step_time_ms = 900;
    let plan = plan_pbft_manager_transition(fact);

    assert_eq!(plan.status, PbftManagerTransitionStatus::Ready);
    assert_eq!(plan.new_state, PbftManagerRuntimeStateCode::Finish);
    assert_eq!(plan.new_step, 13);
    assert_eq!(plan.current_round_lambda_ms, 200);
    assert_eq!(plan.next_step_time_ms, 1_000);
    assert!(plan.reset_next_voted_statuses);
}

#[test]
fn transition_planner_resets_lambda_when_network_is_far_ahead() {
    let mut fact = transition_fact(PbftManagerTransitionKind::LoopBackFinish);
    fact.step = 14;
    fact.current_round_lambda_ms = 800;
    fact.network_next_voting_step = 24;
    let plan = plan_pbft_manager_transition(fact);

    assert_eq!(plan.new_step, 15);
    assert_eq!(plan.current_round_lambda_ms, 100);
}

#[test]
fn transition_and_advance_planners_reject_invalid_facts() {
    let mut invalid = transition_fact(PbftManagerTransitionKind::ToFilter);
    invalid.step = 0;
    let plan = plan_pbft_manager_transition(invalid);
    assert_eq!(plan.status, PbftManagerTransitionStatus::InvalidFact);
    assert_eq!(plan.error_code, "PBFT_MANAGER_TRANSITION_INVALID_CURSOR");

    let no_candidate = plan_pbft_manager_advance_round(PbftManagerAdvanceRoundFact {
        period: 10,
        current_round: 2,
        has_new_round: false,
        new_round: 0,
    });
    assert_eq!(no_candidate.status, PbftManagerTransitionStatus::Ready);
    assert!(!no_candidate.should_advance);

    let invalid_round = plan_pbft_manager_advance_round(PbftManagerAdvanceRoundFact {
        period: 10,
        current_round: 2,
        has_new_round: true,
        new_round: 2,
    });
    assert_eq!(
        invalid_round.status,
        PbftManagerTransitionStatus::InvalidFact
    );
    assert_eq!(
        invalid_round.error_code,
        "PBFT_MANAGER_ADVANCE_ROUND_NON_INCREASING_ROUND"
    );
}
