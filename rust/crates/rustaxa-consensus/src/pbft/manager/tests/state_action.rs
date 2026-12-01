//! Checks state action planning and each effect report.

use super::*;

#[test]
fn state_action_planner_selects_value_proposal_starting_value() {
    let mut fact = state_fact(PbftManagerRuntimeStateCode::ValueProposal);
    fact.has_previous_round_next_null = true;
    let plan = plan_pbft_manager_state_action(fact.clone());
    assert_eq!(plan.status, PbftManagerStateActionStatus::Ready);
    assert_eq!(
        plan.primary_intent,
        PbftManagerStateActionIntent::ProposeNewBlock
    );

    fact.has_previous_round_next_null = false;
    fact.has_previous_round_next_value = true;
    let plan = plan_pbft_manager_state_action(fact);
    assert_eq!(
        plan.primary_intent,
        PbftManagerStateActionIntent::ReproposePreviousRoundNextValue
    );
    assert_eq!(plan.primary_hash, [0x11; 32]);
}

#[test]
fn state_action_planner_selects_filter_branches() {
    let mut fact = state_fact(PbftManagerRuntimeStateCode::Filter);
    fact.round = 1;
    let plan = plan_pbft_manager_state_action(fact.clone());
    assert_eq!(
        plan.primary_intent,
        PbftManagerStateActionIntent::IdentifyLeaderAndSoftVote
    );

    fact.round = 2;
    fact.has_previous_round_next_value = true;
    let plan = plan_pbft_manager_state_action(fact);
    assert_eq!(
        plan.primary_intent,
        PbftManagerStateActionIntent::SoftVotePreviousRoundNextValue
    );
    assert_eq!(plan.primary_hash, [0x11; 32]);
}

#[test]
fn state_action_planner_selects_certify_timeout_and_vote() {
    let mut fact = state_fact(PbftManagerRuntimeStateCode::Certify);
    fact.elapsed_round_ms = 950;
    let plan = plan_pbft_manager_state_action(fact.clone());
    assert_eq!(plan.primary_intent, PbftManagerStateActionIntent::GoFinish);
    assert!(plan.go_finish_state);

    fact.elapsed_round_ms = 250;
    fact.has_current_round_soft_value = true;
    let plan = plan_pbft_manager_state_action(fact);
    assert_eq!(
        plan.primary_intent,
        PbftManagerStateActionIntent::CertVoteCurrentSoftValue
    );
    assert_eq!(plan.primary_hash, [0x22; 32]);
}

#[test]
fn state_action_planner_selects_finish_votes() {
    let mut fact = state_fact(PbftManagerRuntimeStateCode::Finish);
    fact.has_cert_voted_block = true;
    let plan = plan_pbft_manager_state_action(fact.clone());
    assert_eq!(
        plan.primary_intent,
        PbftManagerStateActionIntent::NextVoteCertVotedBlock
    );
    assert_eq!(plan.primary_hash, [0x33; 32]);

    fact.has_cert_voted_block = false;
    fact.has_previous_round_next_null = true;
    let plan = plan_pbft_manager_state_action(fact.clone());
    assert_eq!(
        plan.primary_intent,
        PbftManagerStateActionIntent::NextVoteNullBlock
    );

    fact.has_previous_round_next_null = false;
    fact.has_previous_round_next_value = true;
    let plan = plan_pbft_manager_state_action(fact);
    assert_eq!(
        plan.primary_intent,
        PbftManagerStateActionIntent::NextVotePreviousRoundValue
    );
    assert_eq!(plan.primary_hash, [0x11; 32]);
}

#[test]
fn state_action_planner_selects_second_finish_primary_secondary_and_loopback() {
    let mut fact = state_fact(PbftManagerRuntimeStateCode::FinishPolling);
    fact.current_round_lambda_ms = 1_000;
    fact.has_current_round_soft_value = true;
    fact.has_previous_round_next_null = true;
    fact.elapsed_round_ms = 2_000;
    fact.elapsed_finish_poll_ms = 50;
    let plan = plan_pbft_manager_state_action(fact.clone());
    assert_eq!(
        plan.primary_intent,
        PbftManagerStateActionIntent::NextVoteCurrentSoftValue
    );
    assert_eq!(
        plan.secondary_intent,
        PbftManagerStateActionIntent::NextVoteNullBlock
    );
    assert!(!plan.loop_back_finish_state);

    fact.elapsed_finish_poll_ms = 2_000;
    fact.already_next_voted_value = true;
    fact.already_next_voted_null = true;
    let plan = plan_pbft_manager_state_action(fact);
    assert_eq!(plan.primary_intent, PbftManagerStateActionIntent::Noop);
    assert_eq!(plan.secondary_intent, PbftManagerStateActionIntent::Noop);
    assert!(plan.loop_back_finish_state);
}

#[test]
fn state_action_effect_plan_preserves_single_effect_ordering() {
    let mut fact = state_fact(PbftManagerRuntimeStateCode::Filter);
    fact.round = 2;
    fact.has_previous_round_next_value = true;

    let plan = plan_pbft_manager_state_action_effects(fact);

    assert_eq!(plan.status, PbftManagerStateActionStatus::Ready);
    assert_eq!(plan.effects.len(), 1);
    assert_eq!(
        plan.effects[0].intent,
        PbftManagerStateActionIntent::SoftVotePreviousRoundNextValue
    );
    assert_eq!(plan.effects[0].hash, [0x11; 32]);
    assert!(plan.effects[0].request_proposed_block_sidecar);
    assert_eq!(plan.effects[0].proposed_block_sidecar_hash, [0x11; 32]);
    assert_eq!(plan.effects[0].proposed_block_sidecar_period, 10);
}

#[test]
fn state_action_effect_plan_preserves_primary_then_secondary_order() {
    let mut fact = state_fact(PbftManagerRuntimeStateCode::FinishPolling);
    fact.current_round_lambda_ms = 1_000;
    fact.has_current_round_soft_value = true;
    fact.has_previous_round_next_null = true;

    let plan = plan_pbft_manager_state_action_effects(fact);

    assert_eq!(plan.status, PbftManagerStateActionStatus::Ready);
    assert_eq!(plan.effects.len(), 2);
    assert_eq!(
        plan.effects[0].intent,
        PbftManagerStateActionIntent::NextVoteCurrentSoftValue
    );
    assert!(plan.effects[0].request_proposed_block_sidecar);
    assert_eq!(plan.effects[0].proposed_block_sidecar_hash, [0x22; 32]);
    assert_eq!(plan.effects[0].proposed_block_sidecar_period, 10);
    assert_eq!(
        plan.effects[1].intent,
        PbftManagerStateActionIntent::NextVoteNullBlock
    );
    assert!(!plan.effects[1].request_proposed_block_sidecar);
    assert_eq!(plan.effects[1].proposed_block_sidecar_hash, [0; 32]);
    assert_eq!(plan.effects[1].proposed_block_sidecar_period, 0);
}

#[test]
fn state_action_effect_plan_allows_noop_with_flags() {
    let mut fact = state_fact(PbftManagerRuntimeStateCode::FinishPolling);
    fact.current_round_lambda_ms = 1_000;
    fact.already_next_voted_value = true;
    fact.already_next_voted_null = true;
    fact.elapsed_finish_poll_ms = 2_000;

    let plan = plan_pbft_manager_state_action_effects(fact);

    assert_eq!(plan.status, PbftManagerStateActionStatus::Ready);
    assert!(plan.effects.is_empty());
    assert!(plan.loop_back_finish_state);
}

#[test]
fn state_action_effect_session_advances_only_after_reports() {
    let mut fact = state_fact(PbftManagerRuntimeStateCode::FinishPolling);
    fact.current_round_lambda_ms = 1_000;
    fact.has_current_round_soft_value = true;
    fact.has_previous_round_next_null = true;
    let mut session = create_pbft_manager_state_action_effect_session(fact);

    let first = next_pbft_manager_state_action_effect_session(&mut session);
    assert_eq!(first.status, PbftManagerStateActionSessionStatus::Active);
    assert_eq!(
        first.effect.intent,
        PbftManagerStateActionIntent::NextVoteCurrentSoftValue
    );

    let repeated = next_pbft_manager_state_action_effect_session(&mut session);
    assert_eq!(repeated.cursor, first.cursor);
    assert_eq!(repeated.effect, first.effect);

    let second = report_pbft_manager_state_action_effect_session(
        &mut session,
        PbftManagerStateActionEffectReport {
            cursor: first.cursor,
            intent: first.effect.intent,
            result: PbftManagerStateActionEffectResultCode::Applied,
            error_code: String::new(),
        },
    );
    assert_eq!(second.status, PbftManagerStateActionSessionStatus::Active);
    assert_eq!(
        second.effect.intent,
        PbftManagerStateActionIntent::NextVoteNullBlock
    );

    let done = report_pbft_manager_state_action_effect_session(
        &mut session,
        PbftManagerStateActionEffectReport {
            cursor: second.cursor,
            intent: second.effect.intent,
            result: PbftManagerStateActionEffectResultCode::Applied,
            error_code: String::new(),
        },
    );
    assert_eq!(done.status, PbftManagerStateActionSessionStatus::Complete);
    assert!(done.complete);
    assert!(!done.has_effect);
}

#[test]
fn state_action_effect_session_completes_noop_plan() {
    let mut fact = state_fact(PbftManagerRuntimeStateCode::FinishPolling);
    fact.current_round_lambda_ms = 1_000;
    fact.already_next_voted_value = true;
    fact.already_next_voted_null = true;
    fact.elapsed_finish_poll_ms = 2_000;
    let mut session = create_pbft_manager_state_action_effect_session(fact);

    let step = next_pbft_manager_state_action_effect_session(&mut session);

    assert_eq!(step.status, PbftManagerStateActionSessionStatus::Complete);
    assert!(!step.has_effect);
    assert!(step.loop_back_finish_state);
}

#[test]
fn state_action_effect_session_rejects_mismatched_report() {
    let mut fact = state_fact(PbftManagerRuntimeStateCode::Filter);
    fact.round = 2;
    fact.has_previous_round_next_value = true;
    let mut session = create_pbft_manager_state_action_effect_session(fact);
    let step = next_pbft_manager_state_action_effect_session(&mut session);

    let failed = report_pbft_manager_state_action_effect_session(
        &mut session,
        PbftManagerStateActionEffectReport {
            cursor: step.cursor + 1,
            intent: step.effect.intent,
            result: PbftManagerStateActionEffectResultCode::Applied,
            error_code: String::new(),
        },
    );

    assert_eq!(
        failed.status,
        PbftManagerStateActionSessionStatus::EffectMismatch
    );
    assert_eq!(
        failed.error_code,
        "PBFT_MANAGER_STATE_ACTION_EFFECT_REPORT_MISMATCH"
    );
}

#[test]
fn state_action_effect_session_stops_on_live_rejection() {
    let mut fact = state_fact(PbftManagerRuntimeStateCode::Filter);
    fact.round = 2;
    fact.has_previous_round_next_value = true;
    let mut session = create_pbft_manager_state_action_effect_session(fact);
    let step = next_pbft_manager_state_action_effect_session(&mut session);

    let failed = report_pbft_manager_state_action_effect_session(
        &mut session,
        PbftManagerStateActionEffectReport {
            cursor: step.cursor,
            intent: step.effect.intent,
            result: PbftManagerStateActionEffectResultCode::RejectedLiveCheck,
            error_code: "EXECUTOR_NO_BLOCK".to_string(),
        },
    );

    assert_eq!(
        failed.status,
        PbftManagerStateActionSessionStatus::EffectFailed
    );
    assert_eq!(failed.error_code, "EXECUTOR_NO_BLOCK");
}

#[test]
fn state_action_effect_session_treats_no_work_skip_as_success() {
    let mut fact = state_fact(PbftManagerRuntimeStateCode::ValueProposal);
    fact.has_previous_round_next_null = true;
    let mut session = create_pbft_manager_state_action_effect_session(fact);
    let step = next_pbft_manager_state_action_effect_session(&mut session);

    let done = report_pbft_manager_state_action_effect_session(
        &mut session,
        PbftManagerStateActionEffectReport {
            cursor: step.cursor,
            intent: step.effect.intent,
            result: PbftManagerStateActionEffectResultCode::SkippedNoWork,
            error_code: String::new(),
        },
    );

    assert_eq!(done.status, PbftManagerStateActionSessionStatus::Complete);
    assert!(done.can_continue);
}

#[test]
fn certify_and_finish_poll_compare_signed_durations() {
    for (duration, elapsed, certify, finish) in [
        (50, 0, true, true),
        (100, 0, false, false),
        (100, 1, true, true),
        (101, 1, false, false),
        (101, 2, true, false),
        (101, 3, true, true),
    ] {
        let mut fact = state_fact(PbftManagerRuntimeStateCode::Certify);
        fact.polling_interval_ms = 100;
        fact.current_round_lambda_ms = duration;
        fact.deadline_ms = duration;
        fact.elapsed_round_ms = elapsed;
        assert_eq!(
            plan_pbft_manager_state_action(fact.clone()).go_finish_state,
            certify
        );
        fact.state = PbftManagerRuntimeStateCode::FinishPolling;
        fact.elapsed_finish_poll_ms = elapsed;
        assert_eq!(
            plan_pbft_manager_state_action(fact).loop_back_finish_state,
            finish
        );
    }
}
