//! Count each accept failure. Warn once per sustained failure and report
//! recovery on the first successful accept after a warning.

use std::io;
use std::time::{Duration, Instant};

use super::Service;
use crate::metrics::delivery::{AcceptAvailability, Delivery, ListenerKind};

const STALL_AFTER: Duration = Duration::from_secs(5);

pub(crate) struct AcceptStatus<'a> {
    kind: ListenerKind,
    service: Service,
    transport: &'static str,
    delivery: Option<&'a Delivery>,
    episode: Option<FailureEpisode>,
}

struct FailureEpisode {
    started: Instant,
    failures: u64,
    warned: bool,
}

impl<'a> AcceptStatus<'a> {
    pub(crate) fn new(kind: ListenerKind, delivery: Option<&'a Delivery>) -> Self {
        let (service, transport) = match kind {
            ListenerKind::RpcHttp => (Service::Rpc, "http"),
            ListenerKind::RpcWebSocket => (Service::Rpc, "websocket"),
            ListenerKind::GraphqlHttp => (Service::Graphql, "http"),
            ListenerKind::MetricsHttp => (Service::Metrics, "http"),
        };
        let status = Self {
            kind,
            service,
            transport,
            delivery,
            episode: None,
        };
        status.set_availability(AcceptAvailability::Available);
        status
    }

    pub(crate) fn observe<T>(&mut self, result: &io::Result<T>, now: impl FnOnce() -> Instant) {
        match result {
            Err(error) => {
                if let Some(delivery) = self.delivery {
                    delivery.accept_failed(self.kind);
                }
                let now = now();
                let episode = self.episode.get_or_insert(FailureEpisode {
                    started: now,
                    failures: 0,
                    warned: false,
                });
                episode.failures += 1;
                let elapsed = now.duration_since(episode.started);
                if !episode.warned && elapsed >= STALL_AFTER {
                    episode.warned = true;
                    self.service.accept_stalled(
                        self.transport,
                        elapsed_ms(elapsed),
                        episode.failures,
                        error.kind(),
                    );
                }
            }
            Ok(_) => {
                if let Some(episode) = self.episode.take() {
                    self.set_availability(AcceptAvailability::Available);
                    if episode.warned {
                        self.service.accept_recovered(
                            self.transport,
                            elapsed_ms(now().duration_since(episode.started)),
                            episode.failures,
                        );
                    }
                }
            }
        }
    }

    fn set_availability(&self, availability: AcceptAvailability) {
        if let Some(delivery) = self.delivery {
            delivery.set_accept_availability(self.kind, availability);
        }
    }
}

impl Drop for AcceptStatus<'_> {
    fn drop(&mut self) {
        self.set_availability(AcceptAvailability::Inactive);
    }
}

fn elapsed_ms(elapsed: Duration) -> u64 {
    u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_events::capture;

    #[test]
    fn accept_errors_count_every_failure_and_log_sustained_failure_once() {
        let outcomes = [
            (ListenerKind::RpcHttp, "rustaxa::rpc", "http"),
            (ListenerKind::RpcWebSocket, "rustaxa::rpc", "websocket"),
            (ListenerKind::GraphqlHttp, "rustaxa::graphql", "http"),
            (ListenerKind::MetricsHttp, "rustaxa::metrics", "http"),
        ];
        let delivery = Delivery::default();
        for (kind, target, transport) in outcomes {
            let assert_accept = |failures, available| {
                let state = delivery.listener_accepts()[kind as usize];
                assert_eq!(state.failures, failures);
                assert_eq!(state.available, available);
            };
            assert_accept(0, None);

            let start = Instant::now();
            let logs = capture(|| {
                let mut accept = AcceptStatus::new(kind, Some(&delivery));
                assert_accept(0, Some(true));

                let error = Err::<(), _>(io::Error::from(io::ErrorKind::ConnectionAborted));
                let success = Ok(());
                accept.observe(&error, || start);
                assert_accept(1, Some(false));
                accept.observe(&success, || start + Duration::from_millis(4999));
                assert_accept(1, Some(true));

                for elapsed_ms in [5000, 9999, 10000, 10050] {
                    accept.observe(&error, || start + Duration::from_millis(elapsed_ms));
                }
                assert_accept(5, Some(false));
                accept.observe(&success, || start + Duration::from_millis(10100));
                assert_accept(5, Some(true));
                accept.observe(&success, || panic!("No failure episode"));

                accept.observe(&error, || start + Duration::from_millis(10200));
                assert_accept(6, Some(false));
            });
            assert_accept(6, None);

            assert_eq!(logs.len(), 2);
            for log in &logs {
                assert_eq!(log.target, target);
                assert_eq!(log.fields["transport"], transport);
            }
            assert_eq!(logs[0].level, tracing::Level::WARN);
            assert_eq!(logs[0].fields["event"], "listener_accept_stalled");
            assert_eq!(logs[0].fields["failures"], 3);
            assert_eq!(logs[0].fields["elapsed_ms"], 5000);
            assert_eq!(logs[0].fields["error_kind"], "ConnectionAborted");
            assert_eq!(logs[1].level, tracing::Level::INFO);
            assert_eq!(logs[1].fields["event"], "listener_accept_recovered");
            assert_eq!(logs[1].fields["failures"], 4);
            assert_eq!(logs[1].fields["elapsed_ms"], 5100);
        }
    }
}
