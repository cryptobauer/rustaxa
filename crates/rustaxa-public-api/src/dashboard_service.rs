//! Loopback dashboard listener for embedded assets and cached snapshots.

mod detail;

use crate::http::Listener;
use bytes::Bytes;
use http_body_util::Full;
use hyper::{Method, Request, Response, StatusCode, http::response::Builder};
use rustaxa_types::dashboard::{DetailRequest, DetailStatus};
use serde_json::Value;
use std::{
    io,
    net::{Ipv4Addr, SocketAddr},
    sync::{Arc, RwLock},
    time::Instant,
};

const INDEX: &str = include_str!("dashboard_assets/index.html");
const STYLE: &str = include_str!("dashboard_assets/dashboard.css");
const SCRIPT: &str = include_str!("dashboard_assets/dashboard.js");
const SNAPSHOT_LIMIT: usize = 2 * 1024 * 1024;
const SNAPSHOT_AGE_HEADER: &str = "x-rustaxa-snapshot-age-ms";

#[derive(Clone)]
struct Snapshot {
    bytes: Bytes,
    sampled_at: Instant,
}

/// Owns the listener and the latest serialized snapshot.
pub struct DashboardService {
    listener: Listener,
    snapshot: Arc<RwLock<Option<Snapshot>>>,
}

impl DashboardService {
    /// Binds an IPv4 loopback address independently of the P2P address.
    pub fn bind(
        port: u16,
        query: impl Fn(DetailRequest) -> anyhow::Result<(DetailStatus, Value)> + Send + Sync + 'static,
    ) -> io::Result<Self> {
        let snapshot = Arc::new(RwLock::new(None));
        let detail = Arc::new(detail::Reader::new(query));
        let listener = Listener::bind_read_only((Ipv4Addr::LOCALHOST, port).into(), {
            let snapshot = Arc::clone(&snapshot);
            move |request, _| {
                let snapshot = Arc::clone(&snapshot);
                let detail = Arc::clone(&detail);
                async move {
                    if request.uri().path().starts_with("/detail/")
                        && request.method() == Method::GET
                        && allowed_host(&request)
                    {
                        detail.reply(request.uri()).await
                    } else {
                        reply(&request, &snapshot)
                    }
                }
            }
        })?;
        Ok(Self { listener, snapshot })
    }

    /// Returns the bound address.
    pub fn address(&self) -> SocketAddr {
        self.listener.address()
    }

    /// Replaces the cached snapshot after serialization succeeds.
    pub fn publish(&self, bytes: Vec<u8>, sampled_at: Instant) -> bool {
        if bytes.len() > SNAPSHOT_LIMIT {
            return false;
        }
        *self.snapshot.write().expect("dashboard snapshot") = Some(Snapshot {
            bytes: Bytes::from(bytes),
            sampled_at,
        });
        true
    }
}

fn response_builder() -> Builder {
    Response::builder()
        .header("Cache-Control", "no-store")
        .header("X-Content-Type-Options", "nosniff")
        .header(
            "Content-Security-Policy",
            "default-src 'self'; style-src 'self'; object-src 'none'; frame-ancestors 'none'; base-uri 'none'",
        )
}

fn allowed_host(request: &Request<Bytes>) -> bool {
    request.headers().get("host").is_some_and(|value| {
        value
            .to_str()
            .is_ok_and(|host| matches!(host.split(':').next(), Some("127.0.0.1" | "localhost")))
    })
}

fn reply(request: &Request<Bytes>, snapshot: &RwLock<Option<Snapshot>>) -> Response<Full<Bytes>> {
    let mut response = response_builder();
    let (status, content_type, bytes) = if !allowed_host(request) {
        (StatusCode::FORBIDDEN, "text/plain", Bytes::new())
    } else if request.method() != Method::GET {
        response = response.header("Allow", "GET");
        (StatusCode::METHOD_NOT_ALLOWED, "text/plain", Bytes::new())
    } else {
        match request.uri().path() {
            "/" => (
                StatusCode::OK,
                "text/html; charset=utf-8",
                Bytes::from_static(INDEX.as_bytes()),
            ),
            "/dashboard.css" => (
                StatusCode::OK,
                "text/css; charset=utf-8",
                Bytes::from_static(STYLE.as_bytes()),
            ),
            "/dashboard.js" => (
                StatusCode::OK,
                "text/javascript; charset=utf-8",
                Bytes::from_static(SCRIPT.as_bytes()),
            ),
            "/snapshot.json" => {
                let snapshot = snapshot.read().expect("dashboard snapshot").clone();
                if let Some(snapshot) = snapshot {
                    let age_ms = snapshot.sampled_at.elapsed().as_nanos().div_ceil(1_000_000);
                    response = response.header(SNAPSHOT_AGE_HEADER, age_ms.to_string());
                    (StatusCode::OK, "application/json", snapshot.bytes)
                } else {
                    (
                        StatusCode::SERVICE_UNAVAILABLE,
                        "application/json",
                        Bytes::from_static(b"null"),
                    )
                }
            }
            _ => (StatusCode::NOT_FOUND, "text/plain", Bytes::new()),
        }
    };
    response
        .status(status)
        .header("Content-Type", content_type)
        .body(Full::new(bytes))
        .expect("dashboard response headers")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn dashboard_reports_age_of_the_cached_sample() {
        let service = DashboardService::bind(0, |_| unreachable!()).unwrap();
        let request = Request::builder()
            .uri("/snapshot.json")
            .header("Host", "localhost")
            .body(Bytes::new())
            .unwrap();
        let waiting = reply(&request, &service.snapshot);
        assert_eq!(waiting.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(!waiting.headers().contains_key(SNAPSHOT_AGE_HEADER));

        assert!(service.publish(b"{}".to_vec(), Instant::now() - Duration::from_secs(600)));
        let cached = reply(&request, &service.snapshot);
        let age_ms = |response: &Response<Full<Bytes>>| {
            response.headers()[SNAPSHOT_AGE_HEADER]
                .to_str()
                .unwrap()
                .parse::<u64>()
                .unwrap()
        };
        assert_eq!(cached.status(), StatusCode::OK);
        assert!(age_ms(&cached) >= 600_000);
        assert!(age_ms(&reply(&request, &service.snapshot)) >= age_ms(&cached));

        assert!(service.publish(b"{}".to_vec(), Instant::now()));
        assert!(age_ms(&reply(&request, &service.snapshot)) < age_ms(&cached));
    }
}
