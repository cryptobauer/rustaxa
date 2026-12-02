//! Checks DAG state restoration, period transitions, expiry and order.

use super::*;

fn record(hash: u64, pivot: u64, tips: &[u64], level: u64, difficulty: u64) -> DagManagerBlock {
    DagManagerBlock {
        hash: h(hash),
        pivot: h(pivot),
        tips: tips.iter().copied().map(h).collect(),
        level,
        difficulty: difficulty as u32,
    }
}

#[test]
fn dag_manager_state_add_block_updates_indexes_and_frontier() {
    let mut state = DagManagerState::new(h(1), 0).expect("state");

    state.add_block(record(2, 1, &[], 2, 100)).expect("add");
    state.add_block(record(3, 2, &[1], 3, 50)).expect("add");

    assert_eq!(state.max_level(), 3);
    assert_eq!(state.min_difficulty(), Some(50));
    assert_eq!(state.frontier().pivot, h(3));
    assert!(state.frontier().tips.is_empty());
    assert_eq!(state.block_levels().get(&h(2)), Some(&2));
    assert_eq!(state.block_levels().get(&h(3)), Some(&3));
}

#[test]
fn dag_manager_state_proposer_frontier_facts_use_rust_graph_metadata() {
    let mut state = DagManagerState::new(h(1), 0).expect("state");

    state.add_block(record(2, 1, &[], 2, 100)).expect("add");
    state.add_block(record(3, 2, &[1], 3, 80)).expect("add");
    state.add_block(record(4, 2, &[3], 4, 60)).expect("add");

    let facts = state.proposer_frontier_facts();

    assert_eq!(facts.frontier.pivot, h(3));
    assert_eq!(facts.frontier.tips, vec![h(4)]);
    assert_eq!(facts.propose_level, 5);
    assert_eq!(facts.anchor, h(1));
    assert_eq!(facts.non_finalized_block_count, 3);
    assert_eq!(facts.non_finalized_min_difficulty, 60);
}

#[test]
fn dag_manager_state_rebuild_from_snapshot_restores_state() {
    let snapshot = DagManagerSnapshot {
        anchor: h(1),
        old_anchor: h(1),
        anchor_level: 0,
        period: 5,
        max_level: 9,
        dag_expiry_level: 4,
        non_finalized_min_difficulty: 60,
        non_finalized_blocks: vec![
            record(2, 1, &[], 2, 100),
            record(3, 2, &[1], 3, 80),
            record(4, 3, &[2], 4, 60),
        ],
    };

    let state = DagManagerState::from_snapshot(snapshot, 77).expect("snapshot");
    assert_eq!(state.anchor(), h(1));
    assert_eq!(state.old_anchor(), h(1));
    assert_eq!(state.period(), 5);
    assert_eq!(state.max_level(), 9);
    assert_eq!(state.expiry_level(), 4);
    assert_eq!(state.min_difficulty(), Some(60_u32));
    assert_eq!(state.frontier().pivot, h(4));
    assert!(state.frontier().tips.is_empty());
    assert!(state.total_dag().has_vertex(h(4)));
    assert!(state.pivot_tree().has_vertex(h(4)));
}

#[test]
fn snapshot_conflict_preserves_live_graph_and_frontier() {
    let mut state = DagManagerState::new(h(1), 77).unwrap();
    state.add_block(record(2, 1, &[], 1, 80)).unwrap();
    let previous = state.clone();
    let snapshot = DagManagerSnapshot {
        anchor: h(5),
        old_anchor: h(1),
        anchor_level: 4,
        period: 2,
        max_level: 5,
        dag_expiry_level: 0,
        non_finalized_min_difficulty: 60,
        non_finalized_blocks: vec![record(6, 5, &[], 5, 60), record(6, 5, &[], 5, 61)],
    };
    assert!(state.rebuild_from_snapshot(snapshot).is_err());
    assert_eq!(state, previous);
}

#[test]
fn dag_manager_state_set_finalized_order_updates_anchor_and_rebuilds_graphs() {
    let mut state = DagManagerState::new(h(1), 0).expect("state");
    state.add_block(record(2, 1, &[], 2, 100)).expect("add");
    state.add_block(record(3, 2, &[], 3, 90)).expect("add");
    state.add_block(record(4, 2, &[3], 4, 80)).expect("add");

    let plan = state
        .set_finalized_order(h(4), 1, &[h(2), h(3), h(4)], 4)
        .expect("finalize");
    assert_eq!(plan.finalized_count, 3);
    assert_eq!(plan.previous_period, 0);
    assert_eq!(plan.new_period, 1);
    assert_eq!(plan.previous_anchor, h(1));
    assert_eq!(plan.current_anchor, h(4));
    assert_eq!(plan.dag_expiry_level, 4);
    assert!(plan.counter_update_hashes.is_empty());
    assert!(plan.expired_hashes.is_empty());
    assert!(plan.remaining_hashes.is_empty());
    assert_eq!(state.old_anchor(), h(1));
    assert_eq!(state.anchor(), h(4));
    assert_eq!(state.period(), 1);
    assert!(state.non_finalized_blocks().is_empty());
    assert_eq!(state.block_levels().len(), 1);
    assert_eq!(state.block_levels().get(&h(4)), Some(&4));
    assert_eq!(state.min_difficulty(), None);
    assert_eq!(state.frontier().pivot, h(4));
    assert!(state.frontier().tips.is_empty());
}

#[test]
fn dag_manager_state_set_finalized_order_returns_legacy_unique_count() {
    let mut state = DagManagerState::new(h(1), 0).expect("state");
    state.add_block(record(2, 1, &[], 2, 100)).expect("add");
    state.add_block(record(3, 2, &[], 3, 90)).expect("add");

    let plan = state
        .set_finalized_order(h(3), 1, &[h(2), h(2), h(3), h(99)], 3)
        .expect("finalize");
    assert_eq!(plan.finalized_count, 3);
    assert_eq!(plan.counter_update_hashes, vec![h(99)]);
    assert_eq!(state.anchor(), h(3));
    assert!(state.non_finalized_blocks().is_empty());
}

#[test]
fn dag_manager_state_set_finalized_order_prunes_expired_dependents() {
    let mut state = DagManagerState::new(h(1), 2).expect("state");
    state.add_block(record(2, 1, &[], 2, 100)).expect("add");
    state.add_block(record(3, 2, &[], 3, 90)).expect("add");
    state.add_block(record(4, 3, &[], 4, 80)).expect("add");
    state.add_block(record(5, 1, &[], 1, 70)).expect("add");
    state.add_block(record(6, 5, &[], 6, 60)).expect("add");

    let plan = state
        .set_finalized_order(h(4), 1, &[h(2), h(3), h(4)], 4)
        .expect("finalize");

    assert_eq!(state.expiry_level(), 2);
    assert_eq!(plan.dag_expiry_level, 2);
    assert_eq!(plan.expired_hashes, vec![h(5), h(6)]);
    assert!(plan.remaining_hashes.is_empty());
    assert!(state.non_finalized_blocks().is_empty());
}

#[test]
fn dag_manager_state_set_finalized_order_requires_anchor_in_order() {
    let mut state = DagManagerState::new(h(1), 0).expect("state");
    state.add_block(record(2, 1, &[], 2, 100)).expect("add");

    let err = state
        .set_finalized_order(h(2), 1, &[], 2)
        .expect_err("anchor missing from order");
    assert!(format!("{err:#}").contains("DAG_MANAGER_FINALIZATION_ANCHOR_NOT_IN_ORDER"));
}

#[test]
fn dag_manager_state_advance_empty_period_preserves_anchors() {
    let mut state = DagManagerState::new(h(1), 0).expect("state");
    state.add_block(record(2, 1, &[], 2, 100)).expect("add");

    state.advance_empty_period(1).expect("empty period");
    assert_eq!(state.old_anchor(), H256::zero());
    assert_eq!(state.anchor(), h(1));
    assert_eq!(state.period(), 1);
    assert!(state.non_finalized_blocks().contains_key(&2));
}

#[test]
fn dag_manager_state_set_finalized_order_rejects_invalid_period_transition() {
    let mut state = DagManagerState::new(h(1), 0).expect("state");
    let snapshot = DagManagerSnapshot {
        anchor: h(1),
        old_anchor: h(1),
        anchor_level: 0,
        period: 2,
        max_level: 0,
        dag_expiry_level: 0,
        non_finalized_min_difficulty: u32::MAX,
        non_finalized_blocks: vec![],
    };
    state.rebuild_from_snapshot(snapshot).expect("snapshot");
    let err = state
        .set_finalized_order(h(2), 4, &[], 2)
        .expect_err("period transition must fail");
    assert!(format!("{err:#}").contains("DAG_MANAGER_FINALIZATION_INVALID_PERIOD"));
}

#[test]
fn dag_manager_state_select_non_finalized_hashes_excludes_known() {
    let mut state = DagManagerState::new(h(1), 0).expect("state");
    state.add_block(record(4, 3, &[3], 4, 100)).expect("add");
    state.add_block(record(2, 1, &[], 2, 80)).expect("add");
    state.add_block(record(3, 2, &[1], 3, 90)).expect("add");
    state.add_block(record(6, 3, &[4], 4, 75)).expect("add");
    state.add_block(record(5, 3, &[4], 5, 70)).expect("add");

    let selected = state.select_non_finalized_hashes_excluding_known(&[h(3), h(2), h(3)]);
    assert_eq!(selected, vec![h(4), h(6), h(5)]);
}
