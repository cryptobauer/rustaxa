//! Checks status-driven peer and DAG request selection.

use super::*;

#[test]
fn plan_pbft_sync_start_selects_max_chain_peer() {
    let api = ConsensusNetworkApi::new();

    let plan = api.plan_pbft_sync_start(NetworkPbftSyncStartFacts {
        local_pbft_syncing: false,
        local_pbft_synced_period: 10,
        local_pbft_chain_size: 10,
        candidates: vec![sync_candidate(1, 12, 20), sync_candidate(2, 13, 1)],
    });

    assert_eq!(plan.status, NETWORK_STATUS_PLAN_STATUS_OK);
    assert!(plan.start_sync);
    assert_eq!(plan.peer_id, peer(2));
    assert_eq!(plan.peer_pbft_chain_size, 13);
    assert_eq!(plan.request_period, 11);
    assert!(!plan.enable_snapshot_creation);
}

#[test]
fn plan_pbft_sync_start_breaks_chain_size_ties_by_dag_level() {
    let api = ConsensusNetworkApi::new();

    let plan = api.plan_pbft_sync_start(NetworkPbftSyncStartFacts {
        local_pbft_syncing: false,
        local_pbft_synced_period: 10,
        local_pbft_chain_size: 10,
        candidates: vec![sync_candidate(1, 12, 20), sync_candidate(2, 12, 21)],
    });

    assert!(plan.start_sync);
    assert_eq!(plan.peer_id, peer(2));
}

#[test]
fn plan_pbft_sync_start_skips_light_peer_that_cannot_serve_history() {
    let api = ConsensusNetworkApi::new();
    let mut light = sync_candidate(1, 20, 50);
    light.is_light_node = true;
    light.light_node_history = 4;

    let plan = api.plan_pbft_sync_start(NetworkPbftSyncStartFacts {
        local_pbft_syncing: false,
        local_pbft_synced_period: 10,
        local_pbft_chain_size: 10,
        candidates: vec![light, sync_candidate(2, 13, 1)],
    });

    assert!(plan.start_sync);
    assert_eq!(plan.peer_id, peer(2));
}

#[test]
fn plan_pbft_sync_start_enables_snapshots_when_sync_not_needed() {
    let api = ConsensusNetworkApi::new();

    let plan = api.plan_pbft_sync_start(NetworkPbftSyncStartFacts {
        local_pbft_syncing: false,
        local_pbft_synced_period: 13,
        local_pbft_chain_size: 13,
        candidates: vec![sync_candidate(1, 12, 20)],
    });

    assert_eq!(plan.status, NETWORK_STATUS_PLAN_STATUS_SYNC_NOT_NEEDED);
    assert!(!plan.start_sync);
    assert!(plan.has_peer);
    assert!(plan.enable_snapshot_creation);
}

#[test]
fn plan_pbft_sync_start_returns_no_action_while_already_syncing() {
    let api = ConsensusNetworkApi::new();

    let plan = api.plan_pbft_sync_start(NetworkPbftSyncStartFacts {
        local_pbft_syncing: true,
        local_pbft_synced_period: 10,
        local_pbft_chain_size: 10,
        candidates: vec![sync_candidate(1, 12, 20)],
    });

    assert_eq!(plan.status, NETWORK_STATUS_PLAN_STATUS_ALREADY_SYNCING);
    assert!(!plan.start_sync);
    assert!(!plan.has_peer);
}

#[test]
fn plan_max_chain_peer_selection_selects_highest_chain_peer() {
    let api = ConsensusNetworkApi::new();

    let plan = api.plan_max_chain_peer_selection(NetworkPeerSelectionFacts {
        local_pbft_syncing_period: 10,
        candidates: vec![sync_candidate(1, 12, 20), sync_candidate(2, 13, 1)],
    });

    assert_eq!(plan.status, NETWORK_STATUS_PLAN_STATUS_OK);
    assert!(plan.has_peer);
    assert_eq!(plan.peer_id, peer(2));
    assert_eq!(plan.peer_pbft_chain_size, 13);
}

#[test]
fn plan_max_chain_peer_selection_breaks_ties_by_dag_level() {
    let api = ConsensusNetworkApi::new();

    let plan = api.plan_max_chain_peer_selection(NetworkPeerSelectionFacts {
        local_pbft_syncing_period: 10,
        candidates: vec![sync_candidate(1, 12, 20), sync_candidate(2, 12, 21)],
    });

    assert!(plan.has_peer);
    assert_eq!(plan.peer_id, peer(2));
}

#[test]
fn plan_max_chain_peer_selection_skips_light_peer_that_cannot_serve_history() {
    let api = ConsensusNetworkApi::new();
    let mut light = sync_candidate(1, 20, 50);
    light.is_light_node = true;
    light.light_node_history = 4;

    let plan = api.plan_max_chain_peer_selection(NetworkPeerSelectionFacts {
        local_pbft_syncing_period: 10,
        candidates: vec![light, sync_candidate(2, 13, 1)],
    });

    assert!(plan.has_peer);
    assert_eq!(plan.peer_id, peer(2));
}

#[test]
fn plan_max_chain_peer_selection_returns_no_peer_without_candidates() {
    let api = ConsensusNetworkApi::new();

    let plan = api.plan_max_chain_peer_selection(NetworkPeerSelectionFacts {
        local_pbft_syncing_period: 10,
        candidates: vec![],
    });

    assert_eq!(plan.status, NETWORK_STATUS_PLAN_STATUS_NO_ELIGIBLE_PEER);
    assert!(!plan.has_peer);
}

#[test]
fn plan_pending_dag_blocks_request_accepts_explicit_peer_on_matching_period() {
    let api = ConsensusNetworkApi::new();

    let plan = api.plan_pending_dag_blocks_request(NetworkPendingDagBlocksRequestFacts {
        local_pbft_syncing_period: 12,
        has_explicit_peer: true,
        explicit_peer: sync_candidate(1, 12, 20),
        candidates: vec![],
    });

    assert_eq!(plan.status, NETWORK_STATUS_PLAN_STATUS_OK);
    assert!(plan.request_pending_dag_blocks);
    assert!(plan.has_peer);
    assert_eq!(plan.peer_id, peer(1));
    assert_eq!(plan.request_period, 12);
}

#[test]
fn plan_pending_dag_blocks_request_rejects_explicit_peer_already_synced() {
    let api = ConsensusNetworkApi::new();
    let mut candidate = sync_candidate(1, 12, 20);
    candidate.peer_dag_synced = true;

    let plan = api.plan_pending_dag_blocks_request(NetworkPendingDagBlocksRequestFacts {
        local_pbft_syncing_period: 12,
        has_explicit_peer: true,
        explicit_peer: candidate,
        candidates: vec![],
    });

    assert_eq!(plan.status, NETWORK_STATUS_PLAN_STATUS_DAG_ALREADY_SYNCED);
    assert!(!plan.request_pending_dag_blocks);
    assert!(plan.has_peer);
    assert_eq!(plan.peer_id, peer(1));
}

#[test]
fn plan_pending_dag_blocks_request_selects_max_eligible_peer() {
    let api = ConsensusNetworkApi::new();
    let mut already_synced = sync_candidate(1, 14, 50);
    already_synced.peer_dag_synced = true;
    let mut disallowed = sync_candidate(2, 13, 40);
    disallowed.dag_sync_allowed = false;

    let plan = api.plan_pending_dag_blocks_request(NetworkPendingDagBlocksRequestFacts {
        local_pbft_syncing_period: 12,
        has_explicit_peer: false,
        explicit_peer: sync_candidate(0, 0, 0),
        candidates: vec![
            already_synced,
            disallowed,
            sync_candidate(3, 11, 100),
            sync_candidate(4, 12, 10),
        ],
    });

    assert_eq!(plan.status, NETWORK_STATUS_PLAN_STATUS_OK);
    assert!(plan.request_pending_dag_blocks);
    assert_eq!(plan.peer_id, peer(4));
    assert_eq!(plan.request_period, 12);
}

#[test]
fn plan_pending_dag_blocks_request_breaks_chain_size_ties_by_dag_level() {
    let api = ConsensusNetworkApi::new();

    let plan = api.plan_pending_dag_blocks_request(NetworkPendingDagBlocksRequestFacts {
        local_pbft_syncing_period: 12,
        has_explicit_peer: false,
        explicit_peer: sync_candidate(0, 0, 0),
        candidates: vec![sync_candidate(1, 12, 10), sync_candidate(2, 12, 11)],
    });

    assert!(plan.request_pending_dag_blocks);
    assert_eq!(plan.peer_id, peer(2));
}

#[test]
fn plan_pending_dag_blocks_request_rejects_period_mismatch() {
    let api = ConsensusNetworkApi::new();

    let plan = api.plan_pending_dag_blocks_request(NetworkPendingDagBlocksRequestFacts {
        local_pbft_syncing_period: 11,
        has_explicit_peer: true,
        explicit_peer: sync_candidate(1, 12, 20),
        candidates: vec![],
    });

    assert_eq!(plan.status, NETWORK_STATUS_PLAN_STATUS_DAG_PERIOD_MISMATCH);
    assert!(!plan.request_pending_dag_blocks);
    assert!(plan.has_peer);
    assert_eq!(plan.peer_id, peer(1));
}

#[test]
fn plan_pending_dag_blocks_request_skips_light_peer_that_cannot_serve_history() {
    let api = ConsensusNetworkApi::new();
    let mut light = sync_candidate(1, 20, 50);
    light.is_light_node = true;
    light.light_node_history = 4;

    let plan = api.plan_pending_dag_blocks_request(NetworkPendingDagBlocksRequestFacts {
        local_pbft_syncing_period: 12,
        has_explicit_peer: false,
        explicit_peer: sync_candidate(0, 0, 0),
        candidates: vec![light, sync_candidate(2, 12, 1)],
    });

    assert!(plan.request_pending_dag_blocks);
    assert_eq!(plan.peer_id, peer(2));
}
