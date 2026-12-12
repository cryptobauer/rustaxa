//! Tracks catch-up progress, persistent retries and peer stalls across sync batches.
//! A replacement peer can resolve a retry warning from the previous session.

use super::*;
use crate::production_owner::socket_host::diagnostics::elapsed_ms;

const RETRY_WARNING_DELAY: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(in crate::production_owner::socket_host) struct SyncLog {
    catch_up: Option<CatchUp>,
    retries: Option<RetryLog>,
    stalled_at: Option<Instant>,
}

struct CatchUp {
    started_at: Instant,
    start_period: u64,
    target_period: u64,
}

struct RetryLog {
    started_at: Instant,
    retry_count: u64,
    reported: bool,
}

impl SyncLog {
    pub(super) fn begin(&mut self, now: Instant, local_period: u64, target_period: u64) {
        if let Some(catch_up) = &mut self.catch_up {
            catch_up.target_period = target_period;
        } else {
            tracing::info!(target: "rustaxa::sync", event = "sync_started",
                start_period = local_period, target_period, "PBFT catch-up started");
            self.catch_up = Some(CatchUp {
                started_at: now,
                start_period: local_period,
                target_period,
            });
        }
    }

    pub(super) fn observe(
        &mut self,
        now: Instant,
        finalized_period: Option<u64>,
        advertised_period: Option<u64>,
        active: bool,
        last_stop_reason: u8,
    ) -> Option<u64> {
        let catch_up = self.catch_up.as_mut()?;
        if active {
            if let Some(advertised_period) = advertised_period {
                catch_up.target_period = advertised_period;
            }
            return Some(catch_up.target_period);
        }
        let target_period = catch_up.target_period;
        if last_stop_reason != NETWORK_PBFT_SYNC_STOP_REASON_COMPLETED {
            return None;
        }
        // The last period can leave the sync queue before its durable commit.
        if let Some(finalized_period) = finalized_period
            && finalized_period >= target_period
        {
            let start_period = catch_up.start_period;
            let elapsed_ms = elapsed_ms(catch_up.started_at, now);
            self.catch_up = None;
            self.retry_recovered(finalized_period);
            self.peer_resumed(finalized_period);
            tracing::info!(target: "rustaxa::sync", event = "sync_completed",
                start_period, finalized_period, target_period, elapsed_ms, "PBFT catch-up completed");
            return None;
        }
        Some(target_period)
    }

    pub(super) fn retry(
        &mut self,
        now: Instant,
        reason: &'static str,
        finalized_period: u64,
        sync_queue_size: u64,
    ) {
        let retry = self.retries.get_or_insert(RetryLog {
            started_at: now,
            retry_count: 0,
            reported: false,
        });
        retry.retry_count += 1;
        let elapsed_ms = elapsed_ms(retry.started_at, now);
        if !retry.reported && now.duration_since(retry.started_at) >= RETRY_WARNING_DELAY {
            tracing::warn!(target: "rustaxa::sync", event = "sync_retry_persistent",
                retry_reason = reason, retry_count = retry.retry_count, elapsed_ms,
                sync_queue_size, finalized_period,
                "PBFT sync is waiting for local finalization");
            retry.reported = true;
        }
    }

    pub(super) fn retry_recovered(&mut self, finalized_period: u64) {
        if let Some(retry) = self.retries.take()
            && retry.reported
        {
            tracing::info!(target: "rustaxa::sync", event = "sync_retry_recovered",
                retry_count = retry.retry_count, elapsed_ms = elapsed_ms(retry.started_at, Instant::now()),
                finalized_period, "PBFT sync resumed");
        }
    }

    pub(super) fn interrupt_retries(&mut self) {
        // Report recovery after a retry warning, even if a replacement peer resumes sync.
        if self.retries.as_ref().is_some_and(|retry| !retry.reported) {
            self.retries = None;
        }
    }

    pub(super) fn peer_stalled(&mut self, now: Instant, inactive_ms: u64, target_period: u64) {
        if self.stalled_at.is_none() {
            tracing::warn!(target: "rustaxa::sync", event = "sync_peer_stalled",
                target_period, inactive_ms, "PBFT sync peer stopped sending period data");
            self.stalled_at = Some(now);
        }
    }

    pub(super) fn peer_resumed(&mut self, period: u64) {
        if let Some(stalled_at) = self.stalled_at.take() {
            tracing::info!(target: "rustaxa::sync", event = "sync_peer_recovered",
                period, elapsed_ms = elapsed_ms(stalled_at, Instant::now()), "PBFT sync progressed after peer inactivity");
        }
    }
}

pub(super) struct SyncBatch {
    span: tracing::Span,
    started_at: Instant,
    start_period: u64,
    end_period: Option<u64>,
    period_count: u64,
}

impl SyncBatch {
    pub(super) fn begin(peer: &PeerRef, generation: u64, start_period: u64) -> Option<Self> {
        let span = tracing::debug_span!(target: "rustaxa::sync", parent: None, "apply_sync_batch",
            peer = %format_args!("{:#x}", peer.node.0), generation, start_period);
        (!span.is_disabled()).then(|| Self {
            span,
            started_at: Instant::now(),
            start_period,
            end_period: None,
            period_count: 0,
        })
    }

    pub(super) fn span(&self) -> tracing::Span {
        self.span.clone()
    }

    pub(super) fn record(&mut self, period: u64, action: PbftSyncIngressAction) {
        if period != 0 {
            self.end_period = Some(self.end_period.unwrap_or_default().max(period));
        }
        if action == PbftSyncIngressAction::EnqueuedContinue {
            self.period_count += 1;
        }
    }

    pub(super) fn finish(
        self,
        peer: &PeerRef,
        generation: u64,
        outcome: &str,
        retry_reason: Option<&str>,
    ) {
        tracing::debug!(target: "rustaxa::sync", parent: &self.span, event = "sync_batch",
            peer = %format_args!("{:#x}", peer.node.0), generation, start_period = self.start_period,
            end_period = self.end_period, period_count = self.period_count, outcome, retry_reason,
            elapsed_ms = elapsed_ms(self.started_at, Instant::now()), "PBFT sync batch processed");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catch_up_waits_for_durable_progress_after_sync_queue_drains() {
        let now = Instant::now();
        let mut log = SyncLog::default();
        log.begin(now, 9, 20);
        assert_eq!(
            log.observe(
                now,
                Some(9),
                Some(22),
                true,
                NETWORK_PBFT_SYNC_STOP_REASON_NONE
            ),
            Some(22)
        );
        assert_eq!(
            log.observe(
                now,
                Some(21),
                Some(23),
                false,
                NETWORK_PBFT_SYNC_STOP_REASON_COMPLETED
            ),
            Some(22)
        );
        assert_eq!(
            log.observe(
                now,
                Some(22),
                Some(23),
                false,
                NETWORK_PBFT_SYNC_STOP_REASON_COMPLETED
            ),
            None
        );
        assert!(log.catch_up.is_none());
    }

    #[test]
    fn peer_disconnect_keeps_catch_up_start_for_replacement_peer() {
        let now = Instant::now();
        let mut log = SyncLog::default();
        log.begin(now, 9, 20);
        assert_eq!(
            log.observe(
                now,
                Some(10),
                None,
                false,
                NETWORK_PBFT_SYNC_STOP_REASON_DISCONNECTED
            ),
            None
        );
        log.begin(now + Duration::from_secs(1), 10, 22);
        let catch_up = log.catch_up.unwrap();
        assert_eq!(catch_up.started_at, now);
        assert_eq!(catch_up.start_period, 9);
        assert_eq!(catch_up.target_period, 22);
    }

    #[test]
    fn retry_warning_requires_a_sustained_wait_and_resets_after_recovery() {
        let now = Instant::now();
        let mut log = SyncLog::default();
        log.retry(now, "finalization_queue_not_empty", 12, 3);
        assert!(!log.retries.as_ref().unwrap().reported);
        log.retry(
            now + RETRY_WARNING_DELAY,
            "finalization_queue_not_empty",
            13,
            2,
        );
        assert!(log.retries.as_ref().unwrap().reported);
        log.retry_recovered(15);
        assert!(log.retries.is_none());
    }

    #[test]
    fn interruption_keeps_a_reported_retry_for_recovery_by_a_replacement_peer() {
        let now = Instant::now();
        let mut log = SyncLog::default();
        log.begin(now, 9, 20);
        log.retry(now, "finalization_queue_not_empty", 12, 3);
        log.interrupt_retries();
        assert!(log.retries.is_none());

        log.retry(now, "finalization_queue_not_empty", 12, 3);
        let later = now + RETRY_WARNING_DELAY;
        log.retry(later, "finalization_queue_not_empty", 12, 3);
        log.interrupt_retries();
        log.begin(later, 12, 22);
        let retry = log.retries.as_ref().unwrap();
        assert!(retry.reported);
        assert_eq!(retry.started_at, now);
        assert_eq!(retry.retry_count, 2);

        assert_eq!(
            log.observe(
                later,
                Some(22),
                None,
                false,
                NETWORK_PBFT_SYNC_STOP_REASON_COMPLETED
            ),
            None
        );
        assert!(log.retries.is_none());
    }
}
