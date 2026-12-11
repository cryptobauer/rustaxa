//! Checks runtime action order, tick reports and timing.

use super::*;

#[test]
fn pbft_manager_effect_catalog_has_stable_codes() {
    let effects = [
        PbftManagerEffectKind::ProcessSyncedPbftBlocks,
        PbftManagerEffectKind::BroadcastVotes,
        PbftManagerEffectKind::TryPushCertVotesBlock,
        PbftManagerEffectKind::DetermineNewRound,
        PbftManagerEffectKind::ApplyManagerTransition,
        PbftManagerEffectKind::SleepIneligiblePollingInterval,
        PbftManagerEffectKind::SleepUntilNextStep,
        PbftManagerEffectKind::ConstructProposal,
        PbftManagerEffectKind::ValidateProposedBlock,
        PbftManagerEffectKind::ResolveLeaderBlock,
        PbftManagerEffectKind::GenerateVote,
        PbftManagerEffectKind::PlaceVote,
        PbftManagerEffectKind::GossipVote,
        PbftManagerEffectKind::FinalChainFactOrWait,
        PbftManagerEffectKind::DagFactOrMutation,
        PbftManagerEffectKind::TransactionFactOrMutation,
        PbftManagerEffectKind::PillarFactOrMutation,
        PbftManagerEffectKind::ApplyFinalizationStorage,
        PbftManagerEffectKind::FinalizeFinalChain,
        PbftManagerEffectKind::ApplyDynamicLambda,
        PbftManagerEffectKind::UpdatePbftChain,
        PbftManagerEffectKind::AdvancePeriod,
        PbftManagerEffectKind::ReportPeer,
        PbftManagerEffectKind::ClearCompatibilityCache,
    ];

    for (expected_code, effect) in effects.into_iter().enumerate() {
        assert_eq!(effect.as_u8(), expected_code as u8);
        assert_eq!(PbftManagerEffectKind::from_u8(expected_code as u8), effect);
    }
    assert_eq!(PbftManagerEffectKind::Unknown.as_u8(), 254);
    assert_eq!(
        PbftManagerEffectKind::from_u8(200),
        PbftManagerEffectKind::Unknown
    );
}

#[test]
fn pbft_manager_effect_catalog_marks_external_boundaries() {
    for effect in [
        PbftManagerEffectKind::BroadcastVotes,
        PbftManagerEffectKind::GossipVote,
        PbftManagerEffectKind::FinalChainFactOrWait,
        PbftManagerEffectKind::FinalizeFinalChain,
        PbftManagerEffectKind::ReportPeer,
        PbftManagerEffectKind::SleepIneligiblePollingInterval,
        PbftManagerEffectKind::SleepUntilNextStep,
    ] {
        assert!(
            effect.is_external_boundary(),
            "{effect:?} should stay external"
        );
    }

    for effect in [
        PbftManagerEffectKind::ConstructProposal,
        PbftManagerEffectKind::ValidateProposedBlock,
        PbftManagerEffectKind::ApplyFinalizationStorage,
        PbftManagerEffectKind::ApplyDynamicLambda,
        PbftManagerEffectKind::AdvancePeriod,
    ] {
        assert!(
            !effect.is_external_boundary(),
            "{effect:?} should remain in PBFT ownership scope"
        );
    }
}

fn drain_actions(mut session: PbftManagerRuntimeSession) -> Vec<PbftManagerRuntimeAction> {
    let mut actions = Vec::new();
    loop {
        let step = next_pbft_manager_runtime_action(&session);
        if !step.has_action {
            break;
        }
        let action = step.action.expect("action is present");
        actions.push(action);
        let mut action_report = report(step.cursor, action);
        action_report.result = match action {
            PbftManagerRuntimeAction::TryPushCertVotesBlock
            | PbftManagerRuntimeAction::TryAdvanceRound => {
                PbftManagerRuntimeActionResultCode::NoProgressContinue
            }
            PbftManagerRuntimeAction::TransitionToFilter
            | PbftManagerRuntimeAction::TransitionToCertify
            | PbftManagerRuntimeAction::TransitionToFinish
            | PbftManagerRuntimeAction::TransitionToFinishPolling
            | PbftManagerRuntimeAction::LoopBackFinish
            | PbftManagerRuntimeAction::ResetConsensus => {
                PbftManagerRuntimeActionResultCode::TransitionApplied
            }
            PbftManagerRuntimeAction::SleepUntilNextStep
            | PbftManagerRuntimeAction::SleepIneligiblePollingInterval
            | PbftManagerRuntimeAction::DelayCertifyPoll
            | PbftManagerRuntimeAction::DelayFinishPoll => {
                PbftManagerRuntimeActionResultCode::SleepApplied
            }
            _ => PbftManagerRuntimeActionResultCode::StateActionDone,
        };
        session = report_pbft_manager_runtime_action(session, action_report);
    }
    actions
}

#[test]
fn value_proposal_tick_orders_prestate_state_transition_and_sleep() {
    let actions = drain_actions(create_pbft_manager_runtime_session(fact(
        PbftManagerRuntimeStateCode::ValueProposal,
    )));

    assert_eq!(
        actions,
        vec![
            PbftManagerRuntimeAction::ProcessSyncedPbftBlocks,
            PbftManagerRuntimeAction::MaybeBroadcastVotes,
            PbftManagerRuntimeAction::TryPushCertVotesBlock,
            PbftManagerRuntimeAction::TryAdvanceRound,
            PbftManagerRuntimeAction::RunValueProposal,
            PbftManagerRuntimeAction::TransitionToFilter,
            PbftManagerRuntimeAction::SleepUntilNextStep,
        ]
    );
}

#[test]
fn restarted_filter_waits_before_selecting_its_soft_vote() {
    let mut tick = fact(PbftManagerRuntimeStateCode::Filter);
    tick.step = 2;
    let actions = drain_actions(create_pbft_manager_runtime_session(tick));

    assert_eq!(
        actions,
        [
            PbftManagerRuntimeAction::ProcessSyncedPbftBlocks,
            PbftManagerRuntimeAction::MaybeBroadcastVotes,
            PbftManagerRuntimeAction::TryPushCertVotesBlock,
            PbftManagerRuntimeAction::TryAdvanceRound,
            PbftManagerRuntimeAction::SleepUntilNextStep,
            PbftManagerRuntimeAction::RunFilter,
            PbftManagerRuntimeAction::TransitionToCertify,
            PbftManagerRuntimeAction::SleepUntilNextStep,
        ]
    );
}

#[test]
fn sleep_until_next_step_returns_wait_before_deadline() {
    let plan = plan_pbft_manager_sleep_until_next_step(PbftManagerSleepFact {
        next_step_time_ms: 1_500,
        round_elapsed_ms: 900,
        step: 2,
    });

    assert!(plan.accepted);
    assert!(plan.should_sleep);
    assert_eq!(plan.sleep_ms, 600);
    assert_eq!(plan.step, 2);
    assert!(plan.error_code.is_empty());
}

#[test]
fn sleep_until_next_step_returns_no_wait_after_deadline() {
    let plan = plan_pbft_manager_sleep_until_next_step(PbftManagerSleepFact {
        next_step_time_ms: 1_500,
        round_elapsed_ms: 1_500,
        step: 3,
    });

    assert!(plan.accepted);
    assert!(!plan.should_sleep);
    assert_eq!(plan.sleep_ms, 0);
    assert_eq!(plan.step, 3);
    assert!(plan.error_code.is_empty());
}

#[test]
fn sleep_until_next_step_preserves_negative_elapsed_wait() {
    let plan = plan_pbft_manager_sleep_until_next_step(PbftManagerSleepFact {
        next_step_time_ms: 1_500,
        round_elapsed_ms: -100,
        step: 4,
    });

    assert!(plan.accepted);
    assert!(plan.should_sleep);
    assert_eq!(plan.sleep_ms, 1_600);
    assert_eq!(plan.step, 4);
    assert!(plan.error_code.is_empty());
}

#[test]
fn network_syncing_skips_broadcast_and_cert_push_but_keeps_round_check() {
    let mut tick = fact(PbftManagerRuntimeStateCode::Filter);
    tick.network_pbft_syncing = true;
    let actions = drain_actions(create_pbft_manager_runtime_session(tick));

    assert_eq!(
        actions,
        vec![
            PbftManagerRuntimeAction::ProcessSyncedPbftBlocks,
            PbftManagerRuntimeAction::TryAdvanceRound,
            PbftManagerRuntimeAction::SleepUntilNextStep,
            PbftManagerRuntimeAction::RunFilter,
            PbftManagerRuntimeAction::TransitionToCertify,
            PbftManagerRuntimeAction::SleepUntilNextStep,
        ]
    );
}

#[test]
fn cert_push_progress_completes_with_restart_loop() {
    let mut session =
        create_pbft_manager_runtime_session(fact(PbftManagerRuntimeStateCode::Filter));
    for expected in [
        PbftManagerRuntimeAction::ProcessSyncedPbftBlocks,
        PbftManagerRuntimeAction::MaybeBroadcastVotes,
    ] {
        let step = next_pbft_manager_runtime_action(&session);
        assert_eq!(step.action, Some(expected));
        session = report_pbft_manager_runtime_action(session, report(step.cursor, expected));
    }

    let step = next_pbft_manager_runtime_action(&session);
    assert_eq!(
        step.action,
        Some(PbftManagerRuntimeAction::TryPushCertVotesBlock)
    );
    let mut action_report = report(step.cursor, PbftManagerRuntimeAction::TryPushCertVotesBlock);
    action_report.result = PbftManagerRuntimeActionResultCode::ProgressRestartLoop;
    session = report_pbft_manager_runtime_action(session, action_report);

    let final_step = next_pbft_manager_runtime_action(&session);
    assert!(final_step.complete);
    assert!(final_step.restart_loop);
}

#[test]
fn synced_finalization_progress_completes_with_restart_loop() {
    let mut session =
        create_pbft_manager_runtime_session(fact(PbftManagerRuntimeStateCode::Filter));
    let step = next_pbft_manager_runtime_action(&session);
    assert_eq!(
        step.action,
        Some(PbftManagerRuntimeAction::ProcessSyncedPbftBlocks)
    );
    let mut action_report = report(
        step.cursor,
        PbftManagerRuntimeAction::ProcessSyncedPbftBlocks,
    );
    action_report.result = PbftManagerRuntimeActionResultCode::ProgressRestartLoop;
    session = report_pbft_manager_runtime_action(session, action_report);

    let final_step = next_pbft_manager_runtime_action(&session);
    assert!(final_step.complete);
    assert!(final_step.restart_loop);
}

#[test]
fn advance_round_candidate_emits_reset_effect_and_restarts_after_report() {
    let mut session =
        create_pbft_manager_runtime_session(fact(PbftManagerRuntimeStateCode::Filter));
    for expected in [
        PbftManagerRuntimeAction::ProcessSyncedPbftBlocks,
        PbftManagerRuntimeAction::MaybeBroadcastVotes,
        PbftManagerRuntimeAction::TryPushCertVotesBlock,
    ] {
        let step = next_pbft_manager_runtime_action(&session);
        assert_eq!(step.action, Some(expected));
        let mut action_report = report(step.cursor, expected);
        if expected == PbftManagerRuntimeAction::TryPushCertVotesBlock {
            action_report.result = PbftManagerRuntimeActionResultCode::NoProgressContinue;
        }
        session = report_pbft_manager_runtime_action(session, action_report);
    }

    let step = next_pbft_manager_runtime_action(&session);
    assert_eq!(step.action, Some(PbftManagerRuntimeAction::TryAdvanceRound));
    let mut action_report = report(step.cursor, PbftManagerRuntimeAction::TryAdvanceRound);
    action_report.result = PbftManagerRuntimeActionResultCode::NoProgressContinue;
    action_report.has_new_round = true;
    action_report.new_round = 5;
    session = report_pbft_manager_runtime_action(session, action_report);

    let reset = next_pbft_manager_runtime_action(&session);
    assert_eq!(reset.action, Some(PbftManagerRuntimeAction::ResetConsensus));
    assert!(reset.has_target_round);
    assert_eq!(reset.target_round, 5);

    let mut reset_report = report(reset.cursor, PbftManagerRuntimeAction::ResetConsensus);
    reset_report.result = PbftManagerRuntimeActionResultCode::TransitionApplied;
    session = report_pbft_manager_runtime_action(session, reset_report);
    let complete = next_pbft_manager_runtime_action(&session);
    assert!(complete.complete);
    assert!(complete.restart_loop);
}

#[test]
fn advance_round_rejects_non_increasing_candidate() {
    let mut session =
        create_pbft_manager_runtime_session(fact(PbftManagerRuntimeStateCode::Filter));
    for expected in [
        PbftManagerRuntimeAction::ProcessSyncedPbftBlocks,
        PbftManagerRuntimeAction::MaybeBroadcastVotes,
        PbftManagerRuntimeAction::TryPushCertVotesBlock,
    ] {
        let step = next_pbft_manager_runtime_action(&session);
        assert_eq!(step.action, Some(expected));
        let mut action_report = report(step.cursor, expected);
        if expected == PbftManagerRuntimeAction::TryPushCertVotesBlock {
            action_report.result = PbftManagerRuntimeActionResultCode::NoProgressContinue;
        }
        session = report_pbft_manager_runtime_action(session, action_report);
    }

    let step = next_pbft_manager_runtime_action(&session);
    let mut action_report = report(step.cursor, PbftManagerRuntimeAction::TryAdvanceRound);
    action_report.result = PbftManagerRuntimeActionResultCode::NoProgressContinue;
    action_report.has_new_round = true;
    action_report.new_round = 2;
    session = report_pbft_manager_runtime_action(session, action_report);

    let failed = next_pbft_manager_runtime_action(&session);
    assert_eq!(failed.status, PbftManagerRuntimeStatus::InvalidReport);
    assert_eq!(
        failed.error_code,
        "PBFT_MANAGER_ADVANCE_ROUND_NON_INCREASING_ROUND"
    );
}

#[test]
fn ineligible_wallet_path_sleeps_and_restarts_without_state_action() {
    let mut tick = fact(PbftManagerRuntimeStateCode::ValueProposal);
    tick.has_eligible_wallet = false;
    let mut session = create_pbft_manager_runtime_session(tick);

    loop {
        let step = next_pbft_manager_runtime_action(&session);
        if step.action == Some(PbftManagerRuntimeAction::SleepIneligiblePollingInterval) {
            assert_eq!(step.sleep_ms, tick.polling_interval_ms);
            let mut action_report = report(
                step.cursor,
                PbftManagerRuntimeAction::SleepIneligiblePollingInterval,
            );
            action_report.result = PbftManagerRuntimeActionResultCode::SleepApplied;
            session = report_pbft_manager_runtime_action(session, action_report);
            break;
        }
        let action = step.action.expect("action");
        let mut action_report = report(step.cursor, action);
        if matches!(
            action,
            PbftManagerRuntimeAction::TryPushCertVotesBlock
                | PbftManagerRuntimeAction::TryAdvanceRound
        ) {
            action_report.result = PbftManagerRuntimeActionResultCode::NoProgressContinue;
        }
        if action == PbftManagerRuntimeAction::TryAdvanceRound {
            action_report.has_eligible_wallet = false;
        }
        session = report_pbft_manager_runtime_action(session, action_report);
    }

    let final_step = next_pbft_manager_runtime_action(&session);
    assert!(final_step.complete);
    assert!(final_step.restart_loop);
}

#[test]
fn certify_branch_uses_reported_go_finish_flag() {
    let mut session =
        create_pbft_manager_runtime_session(fact(PbftManagerRuntimeStateCode::Certify));
    loop {
        let step = next_pbft_manager_runtime_action(&session);
        let action = step.action.expect("action");
        if action == PbftManagerRuntimeAction::RunCertify {
            let mut action_report = report(step.cursor, action);
            action_report.go_finish_state = true;
            session = report_pbft_manager_runtime_action(session, action_report);
            break;
        }
        let mut action_report = report(step.cursor, action);
        if matches!(
            action,
            PbftManagerRuntimeAction::TryPushCertVotesBlock
                | PbftManagerRuntimeAction::TryAdvanceRound
        ) {
            action_report.result = PbftManagerRuntimeActionResultCode::NoProgressContinue;
        }
        session = report_pbft_manager_runtime_action(session, action_report);
    }

    let step = next_pbft_manager_runtime_action(&session);
    assert_eq!(
        step.action,
        Some(PbftManagerRuntimeAction::TransitionToFinish)
    );
}

#[test]
fn second_finish_branch_uses_reported_loopback_flag() {
    let mut session =
        create_pbft_manager_runtime_session(fact(PbftManagerRuntimeStateCode::FinishPolling));
    loop {
        let step = next_pbft_manager_runtime_action(&session);
        let action = step.action.expect("action");
        if action == PbftManagerRuntimeAction::RunSecondFinish {
            let mut action_report = report(step.cursor, action);
            action_report.loop_back_finish_state = true;
            session = report_pbft_manager_runtime_action(session, action_report);
            break;
        }
        let mut action_report = report(step.cursor, action);
        if matches!(
            action,
            PbftManagerRuntimeAction::TryPushCertVotesBlock
                | PbftManagerRuntimeAction::TryAdvanceRound
        ) {
            action_report.result = PbftManagerRuntimeActionResultCode::NoProgressContinue;
        }
        session = report_pbft_manager_runtime_action(session, action_report);
    }

    let step = next_pbft_manager_runtime_action(&session);
    assert_eq!(step.action, Some(PbftManagerRuntimeAction::LoopBackFinish));
}

#[test]
fn cursor_mismatch_and_unknown_state_are_explicit_errors() {
    let session = create_pbft_manager_runtime_session(fact(PbftManagerRuntimeStateCode::Unknown));
    let step = next_pbft_manager_runtime_action(&session);
    assert_eq!(step.status, PbftManagerRuntimeStatus::RejectedTick);
    assert_eq!(step.error_code, "PBFT_MANAGER_RUNTIME_UNKNOWN_STATE");

    let session = create_pbft_manager_runtime_session(fact(PbftManagerRuntimeStateCode::Filter));
    let step = next_pbft_manager_runtime_action(&session);
    let mut bad_report = report(step.cursor + 1, step.action.expect("action"));
    bad_report.result = PbftManagerRuntimeActionResultCode::NoProgressContinue;
    let session = report_pbft_manager_runtime_action(session, bad_report);
    assert_eq!(session.status, PbftManagerRuntimeStatus::ActionMismatch);
}

#[test]
fn runtime_rejects_unknown_action_and_result_codes() {
    let session = create_pbft_manager_runtime_session(fact(PbftManagerRuntimeStateCode::Filter));
    let step = next_pbft_manager_runtime_action(&session);

    let mut bad_action = report(step.cursor, PbftManagerRuntimeAction::Unknown);
    bad_action.result = PbftManagerRuntimeActionResultCode::StateActionDone;
    let failed = report_pbft_manager_runtime_action(session.clone(), bad_action);
    assert_eq!(failed.status, PbftManagerRuntimeStatus::ActionMismatch);

    let mut bad_result = report(step.cursor, step.action.expect("action"));
    bad_result.result = PbftManagerRuntimeActionResultCode::Unknown;
    let failed = report_pbft_manager_runtime_action(session, bad_result);
    assert_eq!(failed.status, PbftManagerRuntimeStatus::InvalidReport);
    assert_eq!(failed.error_code, "PBFT_MANAGER_RUNTIME_RESULT_MISMATCH");
}
