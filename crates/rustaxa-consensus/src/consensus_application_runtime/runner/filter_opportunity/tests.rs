use super::*;
use crate::pbft_manager::{PbftManagerStartupRestoreFact, restore_pbft_manager_runtime};

#[test]
fn filter_attempt_keeps_the_original_deadline_and_requires_a_transition() -> Result<()> {
    let proposal = restore_pbft_manager_runtime(PbftManagerStartupRestoreFact {
        current_period: 128,
        persisted_round: 1,
        persisted_step: 1,
        cacti_active_at_chain_size: true,
        rounds_count_dynamic_lambda: 0,
        persisted_dynamic_lambda_ms: 1390,
        genesis_lambda_ms: 1390,
        cacti_lambda_max_ms: 1500,
        cacti_lambda_default_ms: 1390,
        executed_pbft_block: false,
        already_next_voted_value: false,
        already_next_voted_null: false,
    });
    let mut timing = ConsensusTimingOrigins::new(400);
    timing.observe(proposal.period, proposal.round, 400);
    let mut filter = proposal.clone();
    filter.state = PbftManagerRuntimeStateCode::Filter;
    filter.step = 2;
    filter.next_step_time_ms = 2780;
    let plan = |now| plan_opportunity(&proposal, &filter, timing, now);
    assert!(plan(2181)?.is_none());
    assert_eq!(plan(2180)?.unwrap().cutoff_ms, 2680);
    assert_eq!(plan(2080)?.unwrap().cutoff_ms, 2630);
    let limit = plan(1000)?.unwrap();
    assert_eq!(limit.cutoff_ms, 1600);
    assert!(limit.matches(&filter));
    assert_eq!(
        remaining_wait(&filter, timing.round_elapsed_ms(1600))?,
        1580
    );
    assert_eq!(remaining_wait(&filter, timing.round_elapsed_ms(3180))?, 0);
    assert!(plan_opportunity(&filter, &filter, timing, 1000)?.is_none());
    let mut interrupted = Some((filter.period, filter.round));
    assert!(defer(&mut interrupted, &filter, timing, 1800)?);
    assert!(defer(&mut interrupted, &filter, timing, 3179)?);
    assert!(!defer(&mut interrupted, &filter, timing, 3180)?);
    assert!(interrupted.is_none());
    let mut changed = filter.clone();
    changed.round += 1;
    assert!(!limit.matches(&changed));
    assert!(plan_opportunity(&proposal, &changed, timing, 1000)?.is_none());
    changed = filter.clone();
    changed.period += 1;
    assert!(!limit.matches(&changed));
    changed = filter.clone();
    changed.next_step_time_ms += 1;
    assert!(!limit.matches(&changed));
    changed = filter;
    changed.state = PbftManagerRuntimeStateCode::Certify;
    assert!(!limit.matches(&changed));
    assert!(plan_opportunity(&proposal, &changed, timing, 1000)?.is_none());
    Ok(())
}
