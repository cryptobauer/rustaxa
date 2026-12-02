use super::*;
use crate::production_owner::operator_error_class;

const PEER_LOSS_THRESHOLD: Duration = Duration::from_secs(30);
const OPERATION_FAILURE_THRESHOLD: Duration = Duration::from_secs(5);
const QUEUE_PRESSURE_THRESHOLD: Duration = Duration::from_secs(5);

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
    pub(super) fn observe<T>(&mut self, operation: &'static str, result: &Result<T>, now: Instant) {
        if let Err(error) = result {
            let started_at = *self.failing_since.get_or_insert(now);
            if !self.failure_reported
                && now.duration_since(started_at) >= OPERATION_FAILURE_THRESHOLD
            {
                let error_class = operator_error_class(error);
                tracing::warn!(target: "rustaxa::network", event = "network_operation_degraded",
                    operation, elapsed_ms = elapsed_ms(started_at, now),
                    error_class, error = error_class.is_none().then(|| format!("{error:#}")).as_deref(),
                    "Network operation continues to fail");
                self.failure_reported = true;
            } else if !self.failure_reported
                && self
                    .last_debug
                    .is_none_or(|last| now.duration_since(last) >= OPERATION_FAILURE_THRESHOLD)
            {
                let error_class = operator_error_class(error);
                tracing::debug!(target: "rustaxa::network", event = "network_operation_failed",
                    operation, error_class,
                    error = error_class.is_none().then(|| format!("{error:#}")).as_deref(),
                    "Network operation failed");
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

#[derive(Default)]
pub(super) struct QueuePressureLog {
    over_limit_since: Option<Instant>,
    pressure_reported: bool,
}

impl QueuePressureLog {
    pub(super) fn observe(&mut self, depth: usize, limit: usize, now: Instant) {
        if depth > limit {
            let started_at = *self.over_limit_since.get_or_insert(now);
            if !self.pressure_reported && now.duration_since(started_at) >= QUEUE_PRESSURE_THRESHOLD
            {
                tracing::warn!(target: "rustaxa::network", event = "packet_queue_over_limit",
                    depth, limit, elapsed_ms = elapsed_ms(started_at, now),
                    "Packet queue remains over the limit");
                self.pressure_reported = true;
            }
        } else if let Some(started_at) = self.over_limit_since.take()
            && std::mem::take(&mut self.pressure_reported)
        {
            tracing::info!(target: "rustaxa::network", event = "packet_queue_recovered",
                depth, limit, elapsed_ms = elapsed_ms(started_at, now),
                "Packet queue returned within the limit");
        }
    }
}

pub(super) fn elapsed_ms(started_at: Instant, now: Instant) -> u64 {
    u64::try_from(now.duration_since(started_at).as_millis()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::production_owner::test_capture::{Value, events};
    use rustaxa_types::concrete_state::ConcreteReadError;
    use tracing::Level;

    #[test]
    fn operation_reports_errors_without_sensitive_storage_details() {
        let now = Instant::now();
        let private_detail = "private-storage-marker";
        let sensitive_error = Result::<()>::Err(
            anyhow::Error::new(ConcreteReadError::Io(private_detail.into()))
                .context("Cannot read state"),
        );
        assert!(format!("{:#}", sensitive_error.as_ref().unwrap_err()).contains(private_detail));
        let ordinary_error = Result::<()>::Err(anyhow::anyhow!("Network scheduler stopped"));
        for (result, error_class, detail) in [
            (&sensitive_error, Some("io"), None),
            (&ordinary_error, None, Some("Network scheduler stopped")),
        ] {
            let mut log = OperationLog::default();
            let reported = events(|| {
                log.observe("handle_event", result, now);
                log.observe("handle_event", result, now + OPERATION_FAILURE_THRESHOLD);
            });
            assert_eq!(reported.len(), 2);
            for (event, level) in reported.iter().zip([Level::DEBUG, Level::WARN]) {
                assert_eq!(event.level, level);
                assert_eq!(
                    event.fields.get("error_class"),
                    error_class.map(|class| Value::Text(class.into())).as_ref()
                );
                assert_eq!(
                    event.fields.get("error"),
                    detail.map(|detail| Value::Text(detail.into())).as_ref()
                );
            }
        }
    }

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

    #[test]
    fn sustained_queue_pressure_reports_once_and_recovers_at_the_limit() {
        let now = Instant::now();
        let threshold = QUEUE_PRESSURE_THRESHOLD;
        let mut log = QueuePressureLog::default();
        let quiet = events(|| {
            log.observe(3, 4, now);
            log.observe(4, 4, now + threshold);
            log.observe(5, 4, now + threshold);
            log.observe(4, 4, now + threshold + Duration::from_millis(1));
            log.observe(3, 4, now + threshold * 2);
        });
        assert!(quiet.is_empty());

        let started_at = now + threshold * 3;
        let reported = events(|| {
            log.observe(5, 4, started_at);
            log.observe(6, 4, started_at + threshold);
            log.observe(7, 4, started_at + threshold * 2);
            log.observe(4, 4, started_at + threshold * 3);
            log.observe(3, 4, started_at + threshold * 4);
        });
        assert_eq!(reported.len(), 2);
        for (event, id, level, depth, elapsed) in [
            (
                &reported[0],
                "packet_queue_over_limit",
                Level::WARN,
                6,
                5_000,
            ),
            (
                &reported[1],
                "packet_queue_recovered",
                Level::INFO,
                4,
                15_000,
            ),
        ] {
            assert_eq!(event.target, "rustaxa::network");
            assert_eq!(event.level, level);
            assert_eq!(event.fields["event"], Value::Text(id.into()));
            assert_eq!(event.fields["depth"], Value::Number(depth));
            assert_eq!(event.fields["limit"], Value::Number(4));
            assert_eq!(event.fields["elapsed_ms"], Value::Number(elapsed));
        }
    }
}
