use super::*;
use crate::production_owner::test_capture::{Value, events};
use tracing::Level;

#[test]
fn packet_queue_metrics_and_proposal_pressure_share_the_same_threshold() {
    let runtime = RuntimeStatus::new(5, true, false);
    for (depth, over_limit) in [(0, false), (4, false), (5, false), (6, true), (0, false)] {
        runtime.packet_queue_depth.store(depth, Ordering::Release);
        let status = runtime.metrics_status();
        assert_eq!(status.packet_queue_depth, depth as u64);
        assert_eq!(status.packet_queue_limit, 5);
        assert_eq!(runtime.packet_queue_over_limit(), over_limit);
        assert!(!status.sync_status_available);
        assert_eq!(status.sync_target_period, None);
    }
}

#[test]
fn status_queries_degrade_and_recover_independently() {
    let mut log = StatusLog::default();
    let now = Instant::now();
    let local = ConsensusLiveStatus {
        period: 10,
        round: 1,
        step: 1,
        finalized_chain_size: 9,
        syncing_period: 0,
        sync_queue_size: 0,
    };
    let busy = Ok(ConsensusLiveStatus {
        sync_queue_size: 1,
        ..local
    });
    let local = Ok(local);
    let sync = Ok(NetworkPbftSyncSnapshot {
        active: false,
        deep_syncing: false,
        generation: 0,
        has_peer: false,
        peer_id: [0; 64],
        has_last_peer: false,
        last_peer_id: [0; 64],
        target_chain_size: 0,
        current_period: 0,
        request_period: 0,
        started_at_ms: 0,
        last_activity_ms: 0,
        elapsed_ms: 0,
        inactive_for_ms: 0,
        start_count: 0,
        stop_count: 0,
        inactivity_count: 0,
        disconnect_count: 0,
        last_stop_reason: 0,
    });
    let local_error = Err(anyhow::anyhow!("Injected local status failure"));
    let sync_error = Err(anyhow::anyhow!("Injected PBFT sync status failure"));
    let reported = events(|| {
        let mut sample =
            |second, local, sync| log.observe(local, sync, now + Duration::from_secs(second));
        assert!(sample(0, &local, &sync));
        assert!(!sample(1, &busy, &sync));
        assert!(!sample(2, &local_error, &sync));
        assert!(!sample(4, &local_error, &sync_error));
        assert!(!sample(7, &local_error, &sync_error));
        assert!(!sample(9, &local_error, &sync_error));
        assert!(sample(10, &local, &sync_error));
        assert!(sample(11, &local, &sync));
        assert!(sample(12, &local, &sync));

        assert!(!sample(13, &local_error, &sync));
        assert!(sample(14, &local, &sync));
        assert!(sample(15, &local, &sync_error));
        assert!(sample(16, &local, &sync));
    });

    let local = "query_consensus_live_status";
    let sync = "query_pbft_sync_status";
    let failed = "network_operation_failed";
    let degraded = "network_operation_degraded";
    let recovered = "network_operation_recovered";
    let expected = [
        (Level::DEBUG, failed, local, None),
        (Level::DEBUG, failed, sync, None),
        (Level::WARN, degraded, local, Some(5_000)),
        (Level::WARN, degraded, sync, Some(5_000)),
        (Level::INFO, recovered, local, Some(8_000)),
        (Level::INFO, recovered, sync, Some(7_000)),
        (Level::DEBUG, failed, local, None),
        (Level::DEBUG, failed, sync, None),
    ];
    assert_eq!(reported.len(), expected.len());
    for (event, (level, id, operation, elapsed)) in reported.iter().zip(expected) {
        assert_eq!(event.target, "rustaxa::network");
        assert_eq!(event.level, level);
        assert_eq!(event.fields["event"], Value::Text(id.into()));
        assert_eq!(event.fields["operation"], Value::Text(operation.into()));
        assert_eq!(
            event.fields.get("elapsed_ms"),
            elapsed.map(Value::Number).as_ref()
        );
    }
}
