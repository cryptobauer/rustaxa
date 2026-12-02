use super::*;

const PEER_LOSS_THRESHOLD: Duration = Duration::from_secs(30);
const OPERATION_FAILURE_THRESHOLD: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(super) struct PeerLog {
    seen_peer: bool,
    disconnected_at: Option<Instant>,
    loss_reported: bool,
}

impl PeerLog {
    pub(super) fn observe(&mut self, peer_count: usize, now: Instant) {
        if peer_count > 0 {
            if !self.seen_peer {
                tracing::info!(target: "rustaxa::network", event = "first_usable_peer", peer_count,
                    "First usable peer connected");
                self.seen_peer = true;
            }
            if let Some(started_at) = self.disconnected_at.take()
                && std::mem::take(&mut self.loss_reported)
            {
                tracing::info!(target: "rustaxa::network", event = "peers_recovered", peer_count,
                    disconnected_ms = elapsed_ms(started_at, now), "Usable peers recovered");
            }
        } else if self.seen_peer && !self.loss_reported {
            let started_at = *self.disconnected_at.get_or_insert(now);
            if now.duration_since(started_at) >= PEER_LOSS_THRESHOLD {
                tracing::warn!(target: "rustaxa::network", event = "all_peers_lost", peer_count,
                    disconnected_ms = elapsed_ms(started_at, now), "No usable peers remain");
                self.loss_reported = true;
            }
        }
    }
}

#[derive(Default)]
pub(super) struct OperationLog {
    failing_since: Option<Instant>,
    last_debug: Option<Instant>,
    failure_reported: bool,
}

impl OperationLog {
    pub(super) fn observe(&mut self, operation: &'static str, result: Result<()>, now: Instant) {
        if let Err(error) = result {
            let started_at = *self.failing_since.get_or_insert(now);
            if !self.failure_reported
                && now.duration_since(started_at) >= OPERATION_FAILURE_THRESHOLD
            {
                tracing::warn!(target: "rustaxa::network", event = "network_operation_degraded",
                    operation, elapsed_ms = elapsed_ms(started_at, now),
                    error = %format_args!("{error:#}"), "Network operation continues to fail");
                self.failure_reported = true;
            } else if !self.failure_reported
                && self
                    .last_debug
                    .is_none_or(|last| now.duration_since(last) >= OPERATION_FAILURE_THRESHOLD)
            {
                tracing::debug!(target: "rustaxa::network", event = "network_operation_failed",
                    operation, error = %format_args!("{error:#}"), "Network operation failed");
                self.last_debug = Some(now);
            }
        } else if let Some(started_at) = self.failing_since.take()
            && std::mem::take(&mut self.failure_reported)
        {
            tracing::info!(target: "rustaxa::network", event = "network_operation_recovered",
                operation, elapsed_ms = elapsed_ms(started_at, now), "Network operation recovered");
        }
    }
}

pub(super) fn elapsed_ms(started_at: Instant, now: Instant) -> u64 {
    now.duration_since(started_at).as_millis() as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peer_loss_requires_a_sustained_outage_after_admission() {
        let now = Instant::now();
        let mut log = PeerLog::default();
        log.observe(0, now);
        assert!(log.disconnected_at.is_none());
        log.observe(1, now);
        log.observe(0, now);
        assert!(!log.loss_reported);
        log.observe(1, now + Duration::from_secs(1));
        assert!(log.disconnected_at.is_none());
        let next_outage = now + Duration::from_secs(2);
        log.observe(0, next_outage);
        log.observe(0, next_outage + PEER_LOSS_THRESHOLD);
        assert!(log.loss_reported);
        assert_eq!(log.disconnected_at, Some(next_outage));
        log.observe(2, next_outage + PEER_LOSS_THRESHOLD);
        assert!(!log.loss_reported);
        assert!(log.disconnected_at.is_none());
    }
}
