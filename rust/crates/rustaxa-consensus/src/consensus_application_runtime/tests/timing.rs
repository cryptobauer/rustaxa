use super::*;

#[test]
fn period_advance_resets_round_epoch_for_lambda_sleep_plan() {
    let mut timing = ConsensusTimingOrigins::new(100);
    timing.observe(1, 1, 100);
    assert_eq!(timing.round_elapsed_ms(400), 300);

    timing.observe(2, 1, 450);
    assert_eq!(timing.period_elapsed_ms(450), 0);
    assert_eq!(timing.round_elapsed_ms(450), 0);

    let plan = plan_pbft_manager_sleep_until_next_step(PbftManagerSleepFact {
        next_step_time_ms: 500,
        round_elapsed_ms: i64::try_from(timing.round_elapsed_ms(450)).unwrap(),
        step: 2,
    });
    assert!(plan.accepted);
    assert!(plan.should_sleep);
    assert_eq!(plan.sleep_ms, 500);
}
