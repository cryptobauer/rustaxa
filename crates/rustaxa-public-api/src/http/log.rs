//! Structured events for public listeners and completed HTTP requests.

use hyper::{Method, StatusCode};
use std::net::SocketAddr;
use std::thread;
use std::time::Instant;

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

    pub(super) fn request_logs_enabled(self) -> bool {
        match self {
            Self::Rpc => tracing::enabled!(target: "rustaxa::rpc", tracing::Level::DEBUG),
            Self::Graphql => tracing::enabled!(target: "rustaxa::graphql", tracing::Level::DEBUG),
            Self::Metrics => tracing::enabled!(target: "rustaxa::metrics", tracing::Level::DEBUG),
        }
    }
}

pub(crate) struct Worker {
    pub service: Service,
    pub transport: &'static str,
    pub name: &'static str,
}

impl Drop for Worker {
    fn drop(&mut self) {
        if thread::panicking() {
            self.service.worker_exited(self.transport, self.name);
        }
    }
}

/// Protocol metadata from the handler. Values are selected by the server.
#[derive(Clone, Copy, Default)]
pub(crate) struct ProtocolResult {
    pub rpc_method: Option<&'static str>,
    pub outcome: Option<&'static str>,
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
        let outcome = protocol.outcome.unwrap_or_else(|| {
            if status.is_client_error() {
                "client_error"
            } else if status.is_server_error() {
                "server_error"
            } else {
                "success"
            }
        });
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
    use super::{Method, RequestLog, Service};

    #[test]
    fn request_log_uses_fixed_names_for_http_methods() {
        let custom = Method::from_bytes(b"untrusted-method-value").unwrap();
        assert_eq!(RequestLog::new(Service::Rpc, &Method::POST).method, "POST");
        assert_eq!(RequestLog::new(Service::Rpc, &custom).method, "unknown");
    }
}
