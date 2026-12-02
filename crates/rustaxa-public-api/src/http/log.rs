//! Structured events for public listeners and completed HTTP requests.

use hyper::{Method, StatusCode};
use std::net::SocketAddr;
use std::sync::Arc;
use std::thread;
use std::time::Instant;

use crate::metrics::Metrics;
use crate::metrics::delivery::{Endpoint, ListenerKind, Outcome, RpcItems, WorkerKind};

#[derive(Clone, Copy)]
pub(crate) enum Service {
    Rpc,
    Graphql,
    Metrics,
}

macro_rules! service_log {
    ($service:expr, $level:ident, $($fields:tt)*) => {
        match $service {
            Service::Rpc => tracing::$level!(target: "rustaxa::rpc", $($fields)*),
            Service::Graphql => tracing::$level!(target: "rustaxa::graphql", $($fields)*),
            Service::Metrics => tracing::$level!(target: "rustaxa::metrics", $($fields)*),
        }
    };
}

impl Service {
    pub(crate) fn listener_ready(self, transport: &'static str, address: SocketAddr) {
        service_log!(self, info, event = "listener_ready", transport, bound_address = %address,
            "Public listener is ready");
    }

    pub(crate) fn bind_failed(
        self,
        transport: &'static str,
        address: SocketAddr,
        error: &std::io::Error,
    ) {
        service_log!(self, warn, event = "listener_bind_failed", transport, address = %address,
            error = %error, "Cannot start public listener");
    }

    pub(crate) fn worker_exited(self, transport: &'static str, worker: &'static str) {
        service_log!(
            self,
            error,
            event = "worker_exited",
            transport,
            worker,
            "Public service worker exited unexpectedly"
        );
    }

    pub(super) fn endpoint(self) -> Option<Endpoint> {
        match self {
            Self::Rpc => Some(Endpoint::RpcHttp),
            Self::Graphql => Some(Endpoint::GraphqlHttp),
            Self::Metrics => None,
        }
    }

    pub(super) fn http_worker(self) -> WorkerKind {
        match self {
            Self::Rpc => WorkerKind::RpcHttp,
            Self::Graphql => WorkerKind::GraphqlHttp,
            Self::Metrics => WorkerKind::MetricsHttp,
        }
    }

    pub(super) fn http_listener(self) -> ListenerKind {
        match self {
            Self::Rpc => ListenerKind::RpcHttp,
            Self::Graphql => ListenerKind::GraphqlHttp,
            Self::Metrics => ListenerKind::MetricsHttp,
        }
    }

    pub(super) fn accept_stalled(
        self,
        transport: &'static str,
        elapsed_ms: u64,
        failures: u64,
        error_kind: std::io::ErrorKind,
    ) {
        service_log!(self, warn, event = "listener_accept_stalled", transport, elapsed_ms,
            failures, error_kind = ?error_kind, "Public listener continues to fail to accept connections");
    }

    pub(super) fn accept_recovered(self, transport: &'static str, elapsed_ms: u64, failures: u64) {
        service_log!(
            self,
            info,
            event = "listener_accept_recovered",
            transport,
            elapsed_ms,
            failures,
            "Public listener accepted a connection after repeated failures"
        );
    }

    pub(super) fn request_logs_enabled(self) -> bool {
        match self {
            Self::Rpc => tracing::enabled!(target: "rustaxa::rpc", tracing::Level::DEBUG),
            Self::Graphql => tracing::enabled!(target: "rustaxa::graphql", tracing::Level::DEBUG),
            Self::Metrics => tracing::enabled!(target: "rustaxa::metrics", tracing::Level::DEBUG),
        }
    }
}

pub(crate) struct Worker {
    kind: WorkerKind,
    metrics: Option<Arc<Metrics>>,
}

impl Worker {
    pub(crate) fn new(kind: WorkerKind, metrics: Option<Arc<Metrics>>) -> Self {
        Self { kind, metrics }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let unexpected = thread::panicking();
        if let Some(metrics) = &self.metrics {
            metrics.delivery().worker_exit(self.kind, unexpected);
        }
        if unexpected {
            let service = match self.kind {
                WorkerKind::RpcHttp | WorkerKind::RpcWebSocket => Service::Rpc,
                WorkerKind::GraphqlHttp => Service::Graphql,
                WorkerKind::MetricsHttp | WorkerKind::MetricsSampler => Service::Metrics,
            };
            let transport = match self.kind {
                WorkerKind::MetricsSampler => "http",
                _ => self.kind.transport_label(),
            };
            service.worker_exited(transport, self.kind.worker_label());
        }
    }
}

/// Protocol metadata from the handler. Values are selected by the server.
#[derive(Clone, Copy, Default)]
pub(crate) struct ProtocolResult {
    pub rpc_method: Option<&'static str>,
    pub outcome: Option<Outcome>,
    pub rpc_items: RpcItems,
}

impl ProtocolResult {
    pub(super) fn outcome(self, status: StatusCode) -> Outcome {
        self.outcome.unwrap_or_else(|| {
            if status.is_client_error() {
                Outcome::ClientError
            } else if status.is_server_error() {
                Outcome::ServerError
            } else {
                Outcome::Success
            }
        })
    }
}

pub(super) struct RequestLog {
    service: Service,
    method: &'static str,
    started: Instant,
}

impl RequestLog {
    pub(super) fn new(service: Service, method: &Method) -> Self {
        let method = match *method {
            Method::GET => "GET",
            Method::HEAD => "HEAD",
            Method::POST => "POST",
            Method::PUT => "PUT",
            Method::DELETE => "DELETE",
            Method::CONNECT => "CONNECT",
            Method::OPTIONS => "OPTIONS",
            Method::TRACE => "TRACE",
            Method::PATCH => "PATCH",
            _ => "unknown",
        };
        Self {
            service,
            method,
            started: Instant::now(),
        }
    }

    pub(super) fn completed(self, status: StatusCode, protocol: ProtocolResult) {
        let elapsed_ms = u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let outcome = protocol.outcome(status).label();
        service_log!(
            self.service,
            debug,
            event = "request_completed",
            transport = "http",
            method = self.method,
            rpc_method = protocol.rpc_method,
            outcome,
            status = status.as_u16(),
            elapsed_ms,
            "HTTP request completed"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::{Method, Metrics, RequestLog, Service, Worker, WorkerKind};
    use std::panic::catch_unwind;
    use std::sync::Arc;

    #[test]
    fn request_log_uses_fixed_names_for_http_methods() {
        let custom = Method::from_bytes(b"untrusted-method-value").unwrap();
        assert_eq!(RequestLog::new(Service::Rpc, &Method::POST).method, "POST");
        assert_eq!(RequestLog::new(Service::Rpc, &custom).method, "unknown");
    }
    #[test]
    fn worker_exit_metrics_classify_normal_return_and_panic() {
        let metrics = Arc::new(Metrics::default());
        drop(Worker::new(WorkerKind::RpcHttp, Some(Arc::clone(&metrics))));
        assert!(
            catch_unwind(|| {
                let _worker = Worker::new(WorkerKind::RpcHttp, Some(Arc::clone(&metrics)));
                panic!("Test worker panic");
            })
            .is_err()
        );
        let scrape = metrics.scrape();
        for outcome in ["expected", "unexpected"] {
            let series = format!(
                r#"rustaxa_service_worker_exits_total{{service="rpc",transport="http",worker="accept",outcome="{outcome}"}} 1"#,
            );
            assert!(scrape.lines().any(|line| line == series));
        }
    }
}
