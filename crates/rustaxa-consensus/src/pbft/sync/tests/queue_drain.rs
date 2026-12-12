//! Checks when a dropped period permits another pop and when a failed push stops sync.

use super::*;

#[test]
fn queue_drain_session_orders_clean_pop_push_update_and_stop() {
    let mut session = create_pbft_sync_queue_drain_session();

    let clean = next_pbft_sync_queue_drain_step(&mut session, 2, 10);
    assert_eq!(clean.action, PbftSyncQueueDrainAction::CleanOldData);
    assert_eq!(clean.clean_before_period, 10);
    assert!(
        report_pbft_sync_queue_drain_step(
            &mut session,
            PbftSyncQueueDrainReport {
                action: PbftSyncQueueDrainAction::CleanOldData,
                success: true,
                accepted_period_data: false,
            }
        )
        .can_continue
    );

    let pop = next_pbft_sync_queue_drain_step(&mut session, 1, 10);
    assert_eq!(pop.action, PbftSyncQueueDrainAction::PopAndProcess);
    assert!(
        report_pbft_sync_queue_drain_step(
            &mut session,
            PbftSyncQueueDrainReport {
                action: PbftSyncQueueDrainAction::PopAndProcess,
                success: true,
                accepted_period_data: true,
            }
        )
        .can_continue
    );

    let push = next_pbft_sync_queue_drain_step(&mut session, 1, 10);
    assert_eq!(push.action, PbftSyncQueueDrainAction::PushAccepted);
    assert!(
        report_pbft_sync_queue_drain_step(
            &mut session,
            PbftSyncQueueDrainReport {
                action: PbftSyncQueueDrainAction::PushAccepted,
                success: true,
                accepted_period_data: false,
            }
        )
        .can_continue
    );

    let update = next_pbft_sync_queue_drain_step(&mut session, 1, 11);
    assert_eq!(update.action, PbftSyncQueueDrainAction::UpdateSyncState);
    assert!(
        report_pbft_sync_queue_drain_step(
            &mut session,
            PbftSyncQueueDrainReport {
                action: PbftSyncQueueDrainAction::UpdateSyncState,
                success: true,
                accepted_period_data: false,
            }
        )
        .can_continue
    );

    let stop = next_pbft_sync_queue_drain_step(&mut session, 0, 11);
    assert_eq!(stop.action, PbftSyncQueueDrainAction::Stop);
    assert_eq!(stop.status, PbftSyncQueueDrainStatus::Complete);
    assert!(!stop.can_continue);
}

#[test]
fn queue_drain_session_continues_after_dropped_candidate() {
    let mut session = create_pbft_sync_queue_drain_session();
    let _ = next_pbft_sync_queue_drain_step(&mut session, 2, 10);
    let _ = report_pbft_sync_queue_drain_step(
        &mut session,
        PbftSyncQueueDrainReport {
            action: PbftSyncQueueDrainAction::CleanOldData,
            success: true,
            accepted_period_data: false,
        },
    );

    let pop = next_pbft_sync_queue_drain_step(&mut session, 2, 10);
    assert_eq!(pop.action, PbftSyncQueueDrainAction::PopAndProcess);
    let result = report_pbft_sync_queue_drain_step(
        &mut session,
        PbftSyncQueueDrainReport {
            action: PbftSyncQueueDrainAction::PopAndProcess,
            success: true,
            accepted_period_data: false,
        },
    );
    assert_eq!(result.status, PbftSyncQueueDrainStatus::Active);

    let next_pop = next_pbft_sync_queue_drain_step(&mut session, 1, 10);
    assert_eq!(next_pop.action, PbftSyncQueueDrainAction::PopAndProcess);
}

#[test]
fn queue_drain_session_stops_on_push_failure_and_invalid_reports() {
    let mut session = create_pbft_sync_queue_drain_session();
    let _ = next_pbft_sync_queue_drain_step(&mut session, 1, 10);
    let _ = report_pbft_sync_queue_drain_step(
        &mut session,
        PbftSyncQueueDrainReport {
            action: PbftSyncQueueDrainAction::CleanOldData,
            success: true,
            accepted_period_data: false,
        },
    );
    let _ = next_pbft_sync_queue_drain_step(&mut session, 1, 10);
    let _ = report_pbft_sync_queue_drain_step(
        &mut session,
        PbftSyncQueueDrainReport {
            action: PbftSyncQueueDrainAction::PopAndProcess,
            success: true,
            accepted_period_data: true,
        },
    );
    let _ = next_pbft_sync_queue_drain_step(&mut session, 1, 10);
    let failed = report_pbft_sync_queue_drain_step(
        &mut session,
        PbftSyncQueueDrainReport {
            action: PbftSyncQueueDrainAction::PushAccepted,
            success: false,
            accepted_period_data: false,
        },
    );
    assert_eq!(failed.status, PbftSyncQueueDrainStatus::PushFailed);
    assert!(!failed.can_continue);

    let mut invalid = create_pbft_sync_queue_drain_session();
    let _ = next_pbft_sync_queue_drain_step(&mut invalid, 1, 10);
    let mismatch = report_pbft_sync_queue_drain_step(
        &mut invalid,
        PbftSyncQueueDrainReport {
            action: PbftSyncQueueDrainAction::PopAndProcess,
            success: true,
            accepted_period_data: false,
        },
    );
    assert_eq!(mismatch.status, PbftSyncQueueDrainStatus::InvalidReport);
}
