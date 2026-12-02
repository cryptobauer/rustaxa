//! Checks generation ownership, guarded stops, retries and peer disconnect behavior.

use super::*;

fn sync_start_request(
    now_ms: u64,
    peer_byte: u8,
    peer_chain_size: u64,
) -> NetworkPbftSyncStartRequest {
    NetworkPbftSyncStartRequest {
        start: true,
        now_ms,
        local_pbft_synced_period: 10,
        local_pbft_chain_size: 10,
        candidates: vec![sync_candidate(peer_byte, peer_chain_size, 20)],
    }
}

fn sync_command(kind: u8, generation: u64, peer_byte: u8) -> NetworkPbftSyncCommandRequest {
    NetworkPbftSyncCommandRequest {
        kind,
        now_ms: 1_100,
        generation,
        peer_id: peer(peer_byte),
        peer_session_id: 0,
        source: NETWORK_PBFT_SYNC_SOURCE_ACTIVE,
        reason: NETWORK_PBFT_SYNC_STOP_REASON_NONE,
        sync_queue_size: 0,
        syncing_period: 10,
        finalized_period: 10,
        remote_period: 10,
        sync_level_size: 10,
        retry_count: 0,
        retry_delay_ms: 100,
    }
}

#[test]
fn native_pbft_sync_start_owns_generation_peer_and_deep_state() {
    let mut api = ConsensusNetworkApi::new();

    let started = api.begin_pbft_sync(sync_start_request(1_000, 7, 20));

    assert!(started.started);
    assert_eq!(started.generation, 1);
    assert_eq!(started.peer_id, peer(7));
    assert_eq!(started.request_period, 11);
    assert!(started.deep_syncing);
    let snapshot = api.pbft_sync_status(1_250);
    assert!(snapshot.active);
    assert!(snapshot.deep_syncing);
    assert_eq!(snapshot.peer_id, peer(7));
    assert_eq!(snapshot.last_peer_id, peer(7));
    assert_eq!(snapshot.elapsed_ms, 250);
    assert_eq!(snapshot.inactive_for_ms, 250);
    assert_eq!(snapshot.start_count, 1);

    let duplicate = api.begin_pbft_sync(sync_start_request(1_300, 8, 30));
    assert!(!duplicate.started);
    assert_eq!(duplicate.status, NETWORK_STATUS_PLAN_STATUS_ALREADY_SYNCING);
    assert_eq!(duplicate.generation, 1);
    assert_eq!(api.pbft_sync_status(1_300).peer_id, peer(7));
}

#[test]
fn native_pbft_sync_period_update_uses_saturating_deep_calculation() {
    let mut api = ConsensusNetworkApi::new();
    assert!(
        api.begin_pbft_sync(sync_start_request(1_000, 7, 20))
            .deep_syncing
    );

    let near_tip = api.update_pbft_sync_period(19);
    assert!(near_tip.active);
    assert!(!near_tip.deep_syncing);

    let beyond_peer_tip = api.update_pbft_sync_period(u64::MAX);
    assert!(beyond_peer_tip.active);
    assert!(!beyond_peer_tip.deep_syncing);
}

#[test]
fn native_completion_waits_for_queue_then_stops_and_requests_followup() {
    let mut api = ConsensusNetworkApi::new();
    let start = api.begin_pbft_sync(sync_start_request(1_000, 7, 20));
    let mut completion = sync_command(5, start.generation, 7);
    completion.sync_queue_size = 1;
    let waiting = api.apply_pbft_sync_command(completion.clone()).unwrap();
    assert!(waiting.accepted);
    assert!(waiting.active);
    assert!(waiting.deep_syncing);
    assert!(waiting.retry);
    assert!(!waiting.restart_sync);

    completion.sync_queue_size = 0;
    let completed = api.apply_pbft_sync_command(completion).unwrap();
    assert!(completed.stopped);
    assert!(!completed.active);
    assert!(!completed.deep_syncing);
    assert!(completed.restart_sync);
    assert!(completed.request_pending_dag_if_idle);
    assert_eq!(
        api.pbft_sync_status(1_100).last_stop_reason,
        NETWORK_PBFT_SYNC_STOP_REASON_COMPLETED
    );
}

#[test]
fn native_last_block_and_delayed_continuation_own_retry_and_stop_policy() {
    let mut api = ConsensusNetworkApi::new();
    let first = api.begin_pbft_sync(sync_start_request(1_000, 7, 200));
    let mut last = sync_command(6, first.generation, 7);
    last.syncing_period = 20;
    last.finalized_period = 1;
    last.remote_period = 20;
    last.sync_level_size = 1;
    assert!(api.apply_pbft_sync_command(last.clone()).unwrap().retry);

    last.finalized_period = 20;
    let next = api.apply_pbft_sync_command(last).unwrap();
    assert!(next.request_next);
    assert!(!next.retry);

    let mut remote_behind = sync_command(6, first.generation, 7);
    remote_behind.syncing_period = 21;
    remote_behind.remote_period = 20;
    assert!(api.apply_pbft_sync_command(remote_behind).unwrap().stopped);

    let second = api.begin_pbft_sync(sync_start_request(2_000, 8, 200));
    let mut delayed = sync_command(7, second.generation, 8);
    delayed.retry_count = 601;
    let exhausted = api.apply_pbft_sync_command(delayed).unwrap();
    assert!(exhausted.stopped);
    assert!(!exhausted.active);
    assert_eq!(
        api.pbft_sync_status(2_100).last_stop_reason,
        NETWORK_PBFT_SYNC_STOP_REASON_TRANSPORT_FAILED
    );
}

#[test]
fn stale_completion_and_command_reports_project_replacement_state() {
    let mut api = ConsensusNetworkApi::new();
    let first = api.begin_pbft_sync(sync_start_request(1_000, 7, 20));
    let mut stop = sync_command(2, first.generation, 7);
    stop.reason = NETWORK_PBFT_SYNC_STOP_REASON_REPLACED;
    assert!(api.apply_pbft_sync_command(stop).unwrap().stopped);
    let second = api.begin_pbft_sync(sync_start_request(2_000, 8, 30));

    let stale = api
        .apply_pbft_sync_command(sync_command(5, first.generation, 7))
        .unwrap();
    assert!(!stale.accepted);
    assert!(stale.active);
    assert!(stale.deep_syncing);
    assert_eq!(stale.generation, second.generation);
    assert_eq!(api.pbft_sync_status(2_100).peer_id, peer(8));

    let inactive_tick = {
        let mut stop = sync_command(2, second.generation, 8);
        stop.reason = NETWORK_PBFT_SYNC_STOP_REASON_COMPLETED;
        assert!(api.apply_pbft_sync_command(stop).unwrap().stopped);
        api.apply_pbft_sync_command(sync_command(4, second.generation, 8))
            .unwrap()
    };
    assert!(!inactive_tick.active);
    assert!(!inactive_tick.deep_syncing);
}

#[test]
fn max_peer_selection_does_not_open_a_sync_generation() {
    let mut api = ConsensusNetworkApi::new();
    let mut request = sync_start_request(1_000, 7, 20);
    request.start = false;
    let selected = api.begin_pbft_sync(request);
    assert!(!selected.started);
    assert!(selected.has_peer);
    assert_eq!(selected.peer_id, peer(7));
    assert!(!api.pbft_sync_status(1_000).active);
}

#[test]
fn native_status_followup_owns_one_block_debounce() {
    let mut api = ConsensusNetworkApi::new();
    let request = NetworkStatusFollowupRequest {
        peer_id: peer(4),
        peer_session_id: 0,
        local_pbft_synced_period: 10,
        local_pbft_period: 11,
        local_pbft_round: 2,
        peer_pbft_chain_size: 11,
        peer_pbft_period: 12,
        peer_pbft_round: 2,
        peer_dag_synced: true,
    };

    assert!(
        !api.process_status_followup(request.clone())
            .request_pbft_sync
    );
    assert!(api.process_status_followup(request).request_pbft_sync);

    let ahead_round = NetworkStatusFollowupRequest {
        peer_id: peer(5),
        peer_session_id: 0,
        local_pbft_synced_period: 10,
        local_pbft_period: 11,
        local_pbft_round: 2,
        peer_pbft_chain_size: 10,
        peer_pbft_period: 11,
        peer_pbft_round: 3,
        peer_dag_synced: true,
    };
    let outcome = api.process_status_followup(ahead_round);
    assert!(outcome.request_next_votes);
    assert_eq!(outcome.next_votes_period, 11);
    assert_eq!(outcome.next_votes_round, 2);
}

#[test]
fn status_followup_uses_only_advertisements_from_the_same_session() {
    let mut api = ConsensusNetworkApi::new();
    let old = NetworkStatusFollowupRequest {
        peer_id: peer(4),
        peer_session_id: 1,
        local_pbft_synced_period: 10,
        local_pbft_period: 11,
        local_pbft_round: 2,
        peer_pbft_chain_size: 11,
        peer_pbft_period: 12,
        peer_pbft_round: 2,
        peer_dag_synced: true,
    };
    let replacement = NetworkStatusFollowupRequest {
        peer_session_id: 2,
        ..old.clone()
    };

    assert!(!api.process_status_followup(old.clone()).request_pbft_sync);
    assert!(
        !api.process_status_followup(replacement.clone())
            .request_pbft_sync
    );
    assert!(!api.process_status_followup(old.clone()).request_pbft_sync);
    let _ = api.handle_pbft_sync_disconnect(NetworkPbftSyncDisconnectRequest {
        generation: 0,
        peer_id: old.peer_id,
        peer_session_id: old.peer_session_id,
    });
    assert!(api.process_status_followup(replacement).request_pbft_sync);
}

#[test]
fn native_source_correlation_retains_last_peer_after_stop() {
    let mut api = ConsensusNetworkApi::new();
    let start = api.begin_pbft_sync(sync_start_request(1_000, 7, 20));
    let active = api.admit_pbft_sync_source(NetworkPbftSyncSourceRequest {
        peer_id: peer(7),
        source: NETWORK_PBFT_SYNC_SOURCE_ACTIVE,
    });
    assert!(active.accepted);
    assert_eq!(active.generation, start.generation);
    assert!(
        !api.admit_pbft_sync_source(NetworkPbftSyncSourceRequest {
            peer_id: peer(8),
            source: NETWORK_PBFT_SYNC_SOURCE_ACTIVE,
        })
        .accepted
    );

    assert!(
        api.stop_pbft_sync(NetworkPbftSyncStopRequest {
            generation: start.generation,
            peer_id: peer(7),
            reason: NETWORK_PBFT_SYNC_STOP_REASON_COMPLETED,
        })
        .stopped
    );
    assert!(
        !api.admit_pbft_sync_source(NetworkPbftSyncSourceRequest {
            peer_id: peer(7),
            source: NETWORK_PBFT_SYNC_SOURCE_ACTIVE,
        })
        .accepted
    );
    assert!(
        api.admit_pbft_sync_source(NetworkPbftSyncSourceRequest {
            peer_id: peer(7),
            source: NETWORK_PBFT_SYNC_SOURCE_LAST,
        })
        .accepted
    );
}

#[test]
fn stale_generation_reports_cannot_stop_or_touch_replacement_sync() {
    let mut api = ConsensusNetworkApi::new();
    let first = api.begin_pbft_sync(sync_start_request(1_000, 7, 20));
    assert!(
        api.stop_pbft_sync(NetworkPbftSyncStopRequest {
            generation: first.generation,
            peer_id: peer(7),
            reason: NETWORK_PBFT_SYNC_STOP_REASON_REPLACED,
        })
        .stopped
    );
    let second = api.begin_pbft_sync(sync_start_request(2_000, 8, 30));
    assert_eq!(second.generation, first.generation + 1);

    assert!(
        !api.record_pbft_sync_activity(NetworkPbftSyncActivityRequest {
            now_ms: 9_000,
            generation: first.generation,
            peer_id: peer(7),
        })
        .accepted
    );
    assert!(
        !api.stop_pbft_sync(NetworkPbftSyncStopRequest {
            generation: first.generation,
            peer_id: peer(7),
            reason: NETWORK_PBFT_SYNC_STOP_REASON_TRANSPORT_FAILED,
        })
        .stopped
    );
    assert!(
        !api.handle_pbft_sync_disconnect(NetworkPbftSyncDisconnectRequest {
            generation: first.generation,
            peer_id: peer(7),
            peer_session_id: 0,
        })
        .stopped
    );
    let current = api.pbft_sync_status(9_000);
    assert!(current.active);
    assert_eq!(current.generation, second.generation);
    assert_eq!(current.peer_id, peer(8));
    assert_eq!(current.last_activity_ms, 2_000);
}

#[test]
fn query_is_side_effect_free_and_timer_expires_only_after_threshold() {
    let mut api = ConsensusNetworkApi::new();
    let start = api.begin_pbft_sync(sync_start_request(1_000, 7, 20));

    let overdue_query = api.pbft_sync_status(61_001);
    assert!(overdue_query.active);
    assert_eq!(overdue_query.inactive_for_ms, 60_001);
    assert!(
        !api.tick_pbft_sync(NetworkPbftSyncTickRequest {
            now_ms: 61_000,
            generation: start.generation,
        })
        .expired
    );
    assert!(api.pbft_sync_status(61_000).active);

    let expired = api.tick_pbft_sync(NetworkPbftSyncTickRequest {
        now_ms: 61_001,
        generation: start.generation,
    });
    assert!(expired.expired);
    assert!(expired.restart_sync);
    let stopped = api.pbft_sync_status(61_001);
    assert!(!stopped.active);
    assert_eq!(stopped.inactivity_count, 1);
    assert_eq!(
        stopped.last_stop_reason,
        NETWORK_PBFT_SYNC_STOP_REASON_INACTIVE
    );
}

#[test]
fn selected_peer_disconnect_stops_generation_and_requests_restart() {
    let mut api = ConsensusNetworkApi::new();
    let start = api.begin_pbft_sync(sync_start_request(1_000, 7, 20));
    let disconnected = api
        .apply_pbft_sync_command(sync_command(3, start.generation, 7))
        .unwrap();
    assert!(disconnected.stopped);
    assert!(disconnected.restart_sync);
    assert!(!disconnected.active);
    let snapshot = api.pbft_sync_status(1_100);
    assert_eq!(snapshot.disconnect_count, 1);
    assert_eq!(
        snapshot.last_stop_reason,
        NETWORK_PBFT_SYNC_STOP_REASON_DISCONNECTED
    );
}
