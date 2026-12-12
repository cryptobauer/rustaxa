//! Checks deterministic graph construction, order, reachability and frontier derivation.

use super::*;

#[test]
fn genesis_graph_has_one_vertex_and_no_edges() {
    let graph = DagGraph::new(h(1));

    assert_eq!(graph.vertex_count(), 1);
    assert_eq!(graph.edge_count(), 0);
    assert!(graph.has_vertex(h(1)));
    assert_eq!(graph.leaves(), vec![h(1)]);
}

#[test]
fn repeated_vertex_insertion_does_not_duplicate_vertices_or_edges() {
    let mut graph = DagGraph::new(h(1));

    assert!(graph.add_vertex_edges(h(2), h(1), &[]));
    assert!(!graph.add_vertex_edges(h(2), h(1), &[]));

    assert_eq!(graph.vertex_count(), 2);
    assert_eq!(graph.edge_count(), 1);
}

#[test]
fn missing_pivot_and_tips_do_not_create_edges() {
    let mut graph = DagGraph::new(h(1));

    assert!(graph.add_vertex_edges(h(2), h(99), &[h(98)]));

    assert_eq!(graph.vertex_count(), 2);
    assert_eq!(graph.edge_count(), 0);
    assert_eq!(graph.leaves(), vec![h(1), h(2)]);
}

#[test]
fn leaf_collection_includes_isolated_vertices_and_is_hash_ordered() {
    let mut graph = DagGraph::new(h(10));

    graph.add_vertex_edges(h(3), H256::zero(), &[]);
    graph.add_vertex_edges(h(2), h(10), &[]);
    graph.add_vertex_edges(h(1), h(10), &[]);

    assert_eq!(graph.leaves(), vec![h(1), h(2), h(3)]);
}

#[test]
fn reachability_handles_self_descendants_missing_and_disconnected_vertices() {
    let mut graph = DagGraph::new(h(1));
    graph.add_vertex_edges(h(2), h(1), &[]);
    graph.add_vertex_edges(h(3), h(2), &[]);
    graph.add_vertex_edges(h(4), H256::zero(), &[]);

    assert!(graph.reachable(h(1), h(1)));
    assert!(graph.reachable(h(1), h(3)));
    assert!(!graph.reachable(h(3), h(1)));
    assert!(!graph.reachable(h(4), h(3)));
    assert!(!graph.reachable(h(99), h(3)));
    assert!(!graph.reachable(h(3), h(99)));
}

#[test]
fn ghost_path_prefers_heaviest_subtree_and_ties_by_smallest_hash() {
    let mut graph = DagGraph::new(h(1));
    graph.add_vertex_edges(h(3), h(1), &[]);
    graph.add_vertex_edges(h(2), h(1), &[]);
    graph.add_vertex_edges(h(4), h(3), &[]);
    graph.add_vertex_edges(h(5), h(3), &[]);

    assert_eq!(graph.ghost_path(h(1)), vec![h(1), h(3), h(4)]);
    assert_eq!(graph.ghost_path(h(99)), Vec::<H256>::new());
}

#[test]
fn compute_order_returns_none_for_missing_anchor() {
    let graph = DagGraph::new(h(1));

    assert_eq!(graph.compute_order(h(99), &BTreeMap::new()), None);
}

#[test]
fn compute_order_keeps_only_blocks_that_reach_anchor() {
    let mut graph = DagGraph::new(h(1));
    graph.add_vertex_edges(h(2), h(1), &[]);
    graph.add_vertex_edges(h(3), h(2), &[]);
    graph.add_vertex_edges(h(4), H256::zero(), &[]);

    let non_finalized = BTreeMap::from([(1, set([h(1), h(2), h(3), h(4)]))]);

    assert_eq!(
        graph.compute_order(h(3), &non_finalized),
        Some(vec![h(1), h(2), h(3)])
    );
}

#[test]
fn compute_order_is_deterministic_for_conflux_fixture() {
    let mut graph = DagGraph::new(h(1));
    graph.add_vertex_edges(h(2), h(1), &[]);
    graph.add_vertex_edges(h(3), h(1), &[]);
    graph.add_vertex_edges(h(4), h(2), &[h(3)]);
    graph.add_vertex_edges(h(5), h(2), &[]);
    graph.add_vertex_edges(h(7), h(3), &[]);
    graph.add_vertex_edges(h(6), h(4), &[h(5), h(7)]);
    graph.add_vertex_edges(h(8), h(2), &[]);
    graph.add_vertex_edges(h(11), h(7), &[]);
    graph.add_vertex_edges(h(10), h(11), &[h(4)]);
    graph.add_vertex_edges(h(9), h(6), &[h(8), h(10)]);
    graph.add_vertex_edges(h(12), h(9), &[]);

    let non_finalized = BTreeMap::from([(1, set([h(8), h(9), h(10), h(11)]))]);

    assert_eq!(
        graph.compute_order(h(9), &non_finalized),
        Some(vec![h(11), h(10), h(8), h(9)])
    );
}

#[test]
fn compute_order_is_stable_across_insertion_order() {
    let mut left = DagGraph::new(h(1));
    left.add_vertex_edges(h(2), h(1), &[]);
    left.add_vertex_edges(h(3), h(1), &[]);
    left.add_vertex_edges(h(4), h(2), &[h(3)]);

    let mut right = DagGraph::new(h(1));
    right.add_vertex_edges(h(3), h(1), &[]);
    right.add_vertex_edges(h(2), h(1), &[]);
    right.add_vertex_edges(h(4), h(2), &[h(3)]);

    let non_finalized = BTreeMap::from([(1, set([h(2), h(3), h(4)]))]);

    assert_eq!(
        left.compute_order(h(4), &non_finalized),
        right.compute_order(h(4), &non_finalized)
    );
}

#[test]
fn clear_empties_graph_and_allows_rebuild() {
    let mut graph = DagGraph::new(h(1));
    graph.add_vertex_edges(h(2), h(1), &[]);

    graph.clear();
    assert_eq!(graph.vertex_count(), 0);
    assert_eq!(graph.edge_count(), 0);
    assert!(graph.leaves().is_empty());

    graph.add_vertex_edges(h(3), H256::zero(), &[]);
    assert_eq!(graph.vertex_count(), 1);
    assert_eq!(graph.leaves(), vec![h(3)]);
}

#[test]
fn graphviz_dot_uses_current_graph_edges() {
    let mut graph = DagGraph::new(h(1));
    graph.add_vertex_edges(h(2), h(1), &[]);

    let dot = graph.graphviz_dot();

    assert!(dot.contains("\"0000000000000000000000000000000000000000000000000000000000000001\""));
    assert!(dot.contains("\"0000000000000000000000000000000000000000000000000000000000000001\" -> \"0000000000000000000000000000000000000000000000000000000000000002\""));
}

#[test]
fn frontier_derivation_returns_empty_when_ghost_path_is_empty() {
    let frontier = derive_frontier(&[], &[h(1), h(2)]);

    assert_eq!(frontier.pivot, H256::zero());
    assert_eq!(frontier.tips, Vec::<H256>::new());
}

#[test]
fn frontier_derivation_removes_pivot_and_preserves_leaf_order() {
    let frontier = derive_frontier(&[h(10), h(20)], &[h(30), h(20), h(10), h(30), h(2)]);

    assert_eq!(frontier.pivot, h(20));
    assert_eq!(frontier.tips, vec![h(30), h(10), h(30), h(2)]);
}

#[test]
fn order_preserves_reachability_through_omitted_or_unordered_levels() {
    let mut graph = DagGraph::new(h(1));
    for (vertex, pivot, tips) in [
        (2, 1, vec![]),
        (3, 1, vec![]),
        (4, 2, vec![]),
        (5, 3, vec![h(4)]),
        (6, 4, vec![]),
        (7, 5, vec![h(6)]),
        (8, 0, vec![]),
    ] {
        assert!(graph.add_vertex_edges(h(vertex), h(pivot), &tips));
    }
    for anchor in (1..=8).map(h) {
        for mask in 0..512 {
            let blocks = set((1..=9).filter(|i| mask & (1 << (i - 1)) != 0).map(h));
            let expected = set(blocks
                .iter()
                .copied()
                .filter(|v| graph.reachable(*v, anchor))
                .chain([anchor]));
            let flat = BTreeMap::from([(1, blocks.clone())]);
            let order = graph.compute_order(anchor, &flat).unwrap();
            assert_eq!(set(order.iter().copied()), expected);
            assert_eq!(order.len(), expected.len());
            for reverse in [false, true] {
                let mut levels = BTreeMap::new();
                for &v in &blocks {
                    let n = v.to_low_u64_be();
                    levels.insert(if reverse { 10 - n } else { n }, set([v]));
                }
                assert_eq!(graph.compute_order(anchor, &levels).unwrap(), order);
            }
        }
    }
}
