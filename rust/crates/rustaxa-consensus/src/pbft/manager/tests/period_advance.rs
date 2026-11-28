//! Checks executor reports during the finalization period advance.

use super::*;

#[test]
fn advance_period_planner_orders_executor_effects_and_runtime_period_commit() {
    let plan = plan_pbft_manager_advance_period_after_reset(12, true, true);

    assert!(plan.accepted);
    assert_eq!(plan.finalized_chain_size, 12);
    assert_eq!(plan.new_period, 13);
    assert_eq!(
        plan.actions,
        vec![
            PbftManagerAdvancePeriodAction::ApplyExecutedBlockReset,
            PbftManagerAdvancePeriodAction::ResetCurrentRoundTimer,
            PbftManagerAdvancePeriodAction::ResetRewardVoteCounters,
            PbftManagerAdvancePeriodAction::ResetPeriodTimer,
            PbftManagerAdvancePeriodAction::UpdateWalletEligibility,
        ]
    );

    let mut runtime = PbftManagerRuntime::new(restore_pbft_manager_runtime(startup_fact(1, 1)));
    let mut reset_fact = transition_fact(PbftManagerTransitionKind::ResetConsensus);
    reset_fact.target_round = 1;
    let reset_plan = plan_pbft_manager_transition(reset_fact);
    runtime.record_committed_reset(plan.new_period, &reset_plan);

    let wrong_period = runtime.apply_committed_period_advance(plan.new_period + 1);
    assert_eq!(
        wrong_period.status,
        PbftManagerStartupRestoreStatus::InvalidFact
    );
    assert_eq!(runtime.snapshot().period, 10);
    assert!(runtime.plan_advance_period_after_reset(12).accepted);

    let snapshot = runtime.apply_committed_period_advance(plan.new_period);
    assert_eq!(snapshot.status, PbftManagerStartupRestoreStatus::Ready);
    assert_eq!(snapshot.period, 13);
    let consumed = runtime.plan_advance_period_after_reset(12);
    assert!(!consumed.accepted);
    assert_eq!(
        consumed.error_code,
        "PBFT_MANAGER_ADVANCE_PERIOD_RESET_NOT_COMMITTED"
    );

    let rejected = runtime.apply_committed_period_advance(13);
    assert_eq!(
        rejected.status,
        PbftManagerStartupRestoreStatus::InvalidFact
    );
    assert_eq!(
        rejected.error_code,
        "PBFT_MANAGER_ADVANCE_PERIOD_NON_INCREASING_PERIOD"
    );
    assert_eq!(runtime.snapshot().period, 13);
}

#[test]
fn advance_period_action_reports_validate_against_rust_script() {
    let plan = plan_pbft_manager_advance_period_after_reset(12, true, true);

    for (action_index, action) in plan.actions.iter().enumerate() {
        let result = validate_pbft_manager_advance_period_action_report(
            &plan,
            PbftManagerAdvancePeriodActionReport {
                action_index: action_index as u64,
                action: action.as_u8(),
                succeeded: true,
            },
        );
        assert_eq!(
            result.status,
            PbftManagerAdvancePeriodActionReportStatus::Accepted
        );
        assert!(result.accepted);
        assert!(result.error_code.is_empty());
    }

    let skipped = validate_pbft_manager_advance_period_action_report(
        &plan,
        PbftManagerAdvancePeriodActionReport {
            action_index: 1,
            action: PbftManagerAdvancePeriodAction::ResetRewardVoteCounters.as_u8(),
            succeeded: true,
        },
    );
    assert_eq!(
        skipped.status,
        PbftManagerAdvancePeriodActionReportStatus::ActionMismatch
    );
    assert_eq!(
        skipped.error_code,
        "PBFT_MANAGER_ADVANCE_PERIOD_REPORT_ACTION_MISMATCH"
    );

    let failed = validate_pbft_manager_advance_period_action_report(
        &plan,
        PbftManagerAdvancePeriodActionReport {
            action_index: 0,
            action: PbftManagerAdvancePeriodAction::ApplyExecutedBlockReset.as_u8(),
            succeeded: false,
        },
    );
    assert_eq!(
        failed.status,
        PbftManagerAdvancePeriodActionReportStatus::ExecutorRejected
    );

    let out_of_range = validate_pbft_manager_advance_period_action_report(
        &plan,
        PbftManagerAdvancePeriodActionReport {
            action_index: plan.actions.len() as u64,
            action: PbftManagerAdvancePeriodAction::UpdateWalletEligibility.as_u8(),
            succeeded: true,
        },
    );
    assert_eq!(
        out_of_range.status,
        PbftManagerAdvancePeriodActionReportStatus::ActionIndexOutOfRange
    );

    assert!(PbftManagerAdvancePeriodAction::from_u8(7).is_none());
    let removed_action = validate_pbft_manager_advance_period_action_report(
        &plan,
        PbftManagerAdvancePeriodActionReport {
            action_index: (plan.actions.len() - 1) as u64,
            action: 8,
            succeeded: true,
        },
    );
    assert_eq!(
        removed_action.status,
        PbftManagerAdvancePeriodActionReportStatus::UnknownAction
    );
}
