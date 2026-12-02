//! Checks broadcast decisions and counter updates.

use super::*;

#[test]
fn broadcast_planner_selects_round_broadcast() {
    let plan = plan_pbft_manager_broadcast(broadcast_fact(2_100, 0));

    assert_eq!(plan.status, PbftManagerBroadcastStatus::Ready);
    assert_eq!(plan.action, PbftManagerBroadcastAction::RoundVotes);
    assert!(!plan.rebroadcast);
    assert_eq!(plan.next_broadcast_votes_counter, 2);
    assert_eq!(plan.next_rebroadcast_votes_counter, 1);
}

#[test]
fn broadcast_planner_prioritizes_round_rebroadcast() {
    let plan = plan_pbft_manager_broadcast(broadcast_fact(6_100, 10_000));

    assert_eq!(plan.status, PbftManagerBroadcastStatus::Ready);
    assert_eq!(plan.action, PbftManagerBroadcastAction::RoundVotes);
    assert!(plan.rebroadcast);
    assert_eq!(plan.next_broadcast_votes_counter, 2);
    assert_eq!(plan.next_rebroadcast_votes_counter, 2);
    assert_eq!(plan.next_broadcast_reward_votes_counter, 1);
}

#[test]
fn broadcast_planner_selects_period_vote_branches() {
    let rebroadcast = plan_pbft_manager_broadcast(broadcast_fact(0, 6_100));
    assert_eq!(rebroadcast.action, PbftManagerBroadcastAction::PeriodVotes);
    assert!(rebroadcast.rebroadcast);
    assert_eq!(rebroadcast.next_broadcast_reward_votes_counter, 2);
    assert_eq!(rebroadcast.next_rebroadcast_reward_votes_counter, 2);

    let broadcast = plan_pbft_manager_broadcast(broadcast_fact(0, 2_100));
    assert_eq!(broadcast.action, PbftManagerBroadcastAction::PeriodVotes);
    assert!(!broadcast.rebroadcast);
    assert_eq!(broadcast.next_broadcast_reward_votes_counter, 2);
    assert_eq!(broadcast.next_rebroadcast_reward_votes_counter, 1);
}

#[test]
fn broadcast_planner_noops_and_rejects_invalid_facts() {
    let noop = plan_pbft_manager_broadcast(broadcast_fact(2_000, 2_000));
    assert_eq!(noop.status, PbftManagerBroadcastStatus::Ready);
    assert_eq!(noop.action, PbftManagerBroadcastAction::Noop);

    let mut invalid = broadcast_fact(10_000, 10_000);
    invalid.current_round_lambda_ms = 0;
    let rejected = plan_pbft_manager_broadcast(invalid);
    assert_eq!(rejected.status, PbftManagerBroadcastStatus::InvalidFact);

    let mut overflow = broadcast_fact(10_000, 0);
    overflow.broadcast_votes_counter = u32::MAX;
    let rejected = plan_pbft_manager_broadcast(overflow);
    assert_eq!(rejected.status, PbftManagerBroadcastStatus::InvalidFact);
    assert_eq!(
        rejected.error_code,
        "PBFT_MANAGER_BROADCAST_COUNTER_OVERFLOW"
    );
}

#[test]
fn broadcast_report_gates_counter_updates() {
    let plan = plan_pbft_manager_broadcast(broadcast_fact(2_100, 0));
    let accepted = report_pbft_manager_broadcast(
        plan.clone(),
        PbftManagerBroadcastReport {
            action: PbftManagerBroadcastAction::RoundVotes,
            rebroadcast: false,
            success: true,
            error_code: String::new(),
        },
    );
    assert_eq!(accepted.status, PbftManagerBroadcastStatus::Ready);
    assert!(accepted.apply_counters);
    assert_eq!(accepted.broadcast_votes_counter, 2);

    let failed = report_pbft_manager_broadcast(
        plan.clone(),
        PbftManagerBroadcastReport {
            action: PbftManagerBroadcastAction::RoundVotes,
            rebroadcast: false,
            success: false,
            error_code: "NETWORK_DOWN".to_string(),
        },
    );
    assert_eq!(failed.status, PbftManagerBroadcastStatus::ExecutorFailed);
    assert!(!failed.apply_counters);

    let mismatch = report_pbft_manager_broadcast(
        plan,
        PbftManagerBroadcastReport {
            action: PbftManagerBroadcastAction::PeriodVotes,
            rebroadcast: false,
            success: true,
            error_code: String::new(),
        },
    );
    assert_eq!(mismatch.status, PbftManagerBroadcastStatus::InvalidReport);
    assert!(!mismatch.apply_counters);
}
