//! Bounded delivery metrics for public listeners and RPC observations.

mod lifecycle;

use std::fmt::Write;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

use rustaxa_types::metrics::DurationHistogram;

use super::exposition::{write_counter, write_family, write_gauge, write_histogram};
pub(crate) use lifecycle::{AcceptAvailability, ListenerKind, Request};
use lifecycle::{ListenerAccept, RequestLifecycle};

#[derive(Clone, Copy)]
pub(crate) enum Endpoint {
    RpcHttp,
    RpcWebSocket,
    GraphqlHttp,
}

impl Endpoint {
    pub(crate) const ALL: [Self; 3] = [Self::RpcHttp, Self::RpcWebSocket, Self::GraphqlHttp];

    pub(crate) fn labels(self) -> &'static str {
        match self {
            Self::RpcHttp => r#"service="rpc",transport="http""#,
            Self::RpcWebSocket => r#"service="rpc",transport="websocket""#,
            Self::GraphqlHttp => r#"service="graphql",transport="http""#,
        }
    }

    fn outcomes(self) -> &'static [Outcome] {
        use Outcome::{ClientError, GraphqlError, RpcError, ServerError, Success};
        match self {
            Self::RpcHttp => &[Success, ClientError, ServerError, RpcError],
            Self::RpcWebSocket => &[Success, RpcError],
            Self::GraphqlHttp => &[Success, ClientError, ServerError, GraphqlError],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Success,
    ClientError,
    ServerError,
    RpcError,
    GraphqlError,
}

impl Outcome {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::ClientError => "client_error",
            Self::ServerError => "server_error",
            Self::RpcError => "rpc_error",
            Self::GraphqlError => "graphql_error",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct RpcItems {
    pub success: u64,
    pub error: u64,
}

#[derive(Clone, Copy)]
pub(crate) enum WorkerKind {
    RpcHttp,
    RpcWebSocket,
    GraphqlHttp,
    MetricsHttp,
    MetricsSampler,
}

impl WorkerKind {
    const ALL: [Self; 5] = [
        Self::RpcHttp,
        Self::RpcWebSocket,
        Self::GraphqlHttp,
        Self::MetricsHttp,
        Self::MetricsSampler,
    ];

    pub(crate) fn service_label(self) -> &'static str {
        match self {
            Self::RpcHttp | Self::RpcWebSocket => "rpc",
            Self::GraphqlHttp => "graphql",
            Self::MetricsHttp | Self::MetricsSampler => "metrics",
        }
    }

    pub(crate) fn transport_label(self) -> &'static str {
        match self {
            Self::RpcWebSocket => "websocket",
            Self::MetricsSampler => "none",
            _ => "http",
        }
    }

    pub(crate) fn worker_label(self) -> &'static str {
        match self {
            Self::MetricsSampler => "sampler",
            _ => "accept",
        }
    }
}

#[derive(Clone, Default)]
struct EndpointRequests {
    counts: [u64; 5],
    duration: DurationHistogram,
    rpc_items: RpcItems,
}

#[derive(Clone, Copy, Default)]
struct ObservationBacklog {
    pending: usize,
    oldest: Option<Instant>,
}

#[derive(Default)]
pub(crate) struct Delivery {
    requests: Mutex<[EndpointRequests; Endpoint::ALL.len()]>,
    request_lifecycle: [RequestLifecycle; Endpoint::ALL.len()],
    listener_accepts: [ListenerAccept; ListenerKind::ALL.len()],
    observation_backlog: Mutex<ObservationBacklog>,
    observation_retries: AtomicU64,
    active_sessions: AtomicU64,
    lag_disconnects: AtomicU64,
    worker_exits: [[AtomicU64; 2]; WorkerKind::ALL.len()],
}

impl Delivery {
    fn record_request(
        &self,
        endpoint: Endpoint,
        outcome: Outcome,
        items: RpcItems,
        elapsed: Duration,
    ) {
        let mut requests = self.requests.lock().expect("public request metrics");
        let request = &mut requests[endpoint as usize];
        request.counts[outcome as usize] += 1;
        request.duration.observe(elapsed);
        request.rpc_items.success += items.success;
        request.rpc_items.error += items.error;
    }

    pub(crate) fn update_observations(&self, pending: usize, oldest: Option<Instant>) {
        *self
            .observation_backlog
            .lock()
            .expect("RPC observation metrics") = ObservationBacklog { pending, oldest };
    }

    pub(crate) fn retry_observation(&self) {
        self.observation_retries.fetch_add(1, Relaxed);
    }

    pub(crate) fn open_session(&self) -> Session<'_> {
        self.active_sessions.fetch_add(1, Relaxed);
        Session(self)
    }

    pub(crate) fn lag_disconnect(&self) {
        self.lag_disconnects.fetch_add(1, Relaxed);
    }

    pub(crate) fn worker_exit(&self, worker: WorkerKind, unexpected: bool) {
        self.worker_exits[worker as usize][usize::from(unexpected)].fetch_add(1, Relaxed);
    }

    pub(super) fn write(&self, text: &mut String) {
        let requests = self
            .requests
            .lock()
            .expect("public request metrics")
            .clone();
        Self::write_requests(text, &requests);
        let backlog = *self
            .observation_backlog
            .lock()
            .expect("RPC observation metrics");
        write_gauge(
            text,
            "rustaxa_rpc_observation_pending",
            "RPC observations awaiting delivery, including the in-flight head",
            backlog.pending,
        );
        write_gauge(
            text,
            "rustaxa_rpc_observation_oldest_age_seconds",
            "Age of the oldest pending RPC observation in seconds",
            backlog
                .oldest
                .map_or(0.0, |oldest| oldest.elapsed().as_secs_f64()),
        );
        write_counter(
            text,
            "rustaxa_rpc_observation_delivery_retries_total",
            "Delivery attempts after an RPC observation was retained",
            self.observation_retries.load(Relaxed),
        );
        write_gauge(
            text,
            "rustaxa_websocket_active_sessions",
            "Active upgraded JSON-RPC WebSocket sessions",
            self.active_sessions.load(Relaxed),
        );
        write_counter(
            text,
            "rustaxa_websocket_lag_disconnects_total",
            "JSON-RPC WebSocket sessions disconnected after confirmed queue lag",
            self.lag_disconnects.load(Relaxed),
        );
        self.write_workers(text);
    }

    fn write_requests(text: &mut String, requests: &[EndpointRequests; Endpoint::ALL.len()]) {
        const REQUESTS: &str = "rustaxa_api_requests_total";
        const DURATION: &str = "rustaxa_api_request_duration_seconds";
        const ITEMS: &str = "rustaxa_jsonrpc_reply_items_total";
        write_family(
            text,
            REQUESTS,
            "Completed public API replies by outcome",
            "counter",
        );
        for endpoint in Endpoint::ALL {
            let counts = &requests[endpoint as usize].counts;
            for &outcome in endpoint.outcomes() {
                writeln!(
                    text,
                    r#"{REQUESTS}{{{},outcome="{}"}} {}"#,
                    endpoint.labels(),
                    outcome.label(),
                    counts[outcome as usize],
                )
                .unwrap();
            }
        }
        write_family(
            text,
            DURATION,
            "Elapsed time through completion of a public API reply in seconds",
            "histogram",
        );
        for endpoint in Endpoint::ALL {
            write_histogram(
                text,
                DURATION,
                endpoint.labels(),
                &requests[endpoint as usize].duration,
            );
        }
        write_family(
            text,
            ITEMS,
            "JSON-RPC reply items from completed public API replies",
            "counter",
        );
        for (endpoint, transport) in [
            (Endpoint::RpcHttp, "http"),
            (Endpoint::RpcWebSocket, "websocket"),
        ] {
            let items = requests[endpoint as usize].rpc_items;
            for (outcome, count) in [("success", items.success), ("error", items.error)] {
                writeln!(
                    text,
                    r#"{ITEMS}{{transport="{transport}",outcome="{outcome}"}} {count}"#
                )
                .unwrap();
            }
        }
    }

    fn write_workers(&self, text: &mut String) {
        const NAME: &str = "rustaxa_service_worker_exits_total";
        write_family(
            text,
            NAME,
            "Public service accept and sampler worker exits",
            "counter",
        );
        for worker in WorkerKind::ALL {
            for (outcome, counter) in ["expected", "unexpected"]
                .into_iter()
                .zip(&self.worker_exits[worker as usize])
            {
                writeln!(
                    text,
                    r#"{NAME}{{service="{}",transport="{}",worker="{}",outcome="{outcome}"}} {}"#,
                    worker.service_label(),
                    worker.transport_label(),
                    worker.worker_label(),
                    counter.load(Relaxed),
                )
                .unwrap();
            }
        }
    }
}

pub(crate) struct Session<'a>(&'a Delivery);

impl Drop for Session<'_> {
    fn drop(&mut self) {
        self.0.active_sessions.fetch_sub(1, Relaxed);
    }
}
