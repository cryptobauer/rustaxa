//! Loopback dashboard listener for embedded assets and cached snapshots.

mod detail;
mod replay;

use crate::http::Listener;
use bytes::Bytes;
use http_body_util::Full;
use hyper::{Method, Request, Response, StatusCode, header::HeaderValue, http::response::Builder};
use rustaxa_types::dashboard::{DetailRequest, DetailStatus};
use rustaxa_types::dashboard_replay::{ReplayKey, ReplayKind, ReplayStatus};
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
const INSTANCE_HEADER: &str = "x-rustaxa-instance";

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
        instance: &str,
        query: impl Fn(DetailRequest) -> anyhow::Result<(DetailStatus, Value)> + Send + Sync + 'static,
        replay: impl Fn(
            ReplayKey,
            ReplayKind,
            &(dyn Fn() -> bool + Sync),
        ) -> anyhow::Result<(ReplayStatus, Value)>
        + Send
        + Sync
        + 'static,
    ) -> io::Result<Self> {
        let instance = HeaderValue::from_str(instance)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
        let snapshot = Arc::new(RwLock::new(None));
        let detail = Arc::new(detail::Reader::new(query));
        let replay = Arc::new(replay::ReplayReader::new(replay));
        let listener = Listener::bind_read_only((Ipv4Addr::LOCALHOST, port).into(), {
            let snapshot = Arc::clone(&snapshot);
            move |request, _| {
                let snapshot = Arc::clone(&snapshot);
                let detail = Arc::clone(&detail);
                let replay = Arc::clone(&replay);
                let instance = instance.clone();
                async move {
                    if request.method() == Method::GET && allowed_host(&request) {
                        let path = request.uri().path();
                        if path.starts_with("/detail/") {
                            return detail_reply(&request, &detail, instance).await;
                        }
                        if path.starts_with("/replay/") {
                            return replay_reply(&request, &replay, instance).await;
                        }
                    }
                    reply(&request, &snapshot)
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

async fn detail_reply(
    request: &Request<Bytes>,
    detail: &detail::Reader,
    instance: HeaderValue,
) -> Response<Full<Bytes>> {
    let mut response = if request
        .headers()
        .get(INSTANCE_HEADER)
        .is_some_and(|expected| *expected != instance)
    {
        restarted()
    } else {
        detail.reply(request.uri()).await
    };
    response.headers_mut().insert(INSTANCE_HEADER, instance);
    response
}

async fn replay_reply(
    request: &Request<Bytes>,
    replay: &replay::ReplayReader,
    instance: HeaderValue,
) -> Response<Full<Bytes>> {
    let mut response = match request.headers().get(INSTANCE_HEADER) {
        Some(expected) if *expected == instance => replay.reply(request.uri()).await,
        Some(_) => restarted(),
        None => detail::short(StatusCode::BAD_REQUEST, br#"{"status":"invalid"}"#),
    };
    response.headers_mut().insert(INSTANCE_HEADER, instance);
    response
}

fn restarted() -> Response<Full<Bytes>> {
    detail::short(StatusCode::CONFLICT, br#"{"status":"restarted"}"#)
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
    use http_body_util::BodyExt;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    #[tokio::test]
    async fn detail_rejects_an_earlier_instance_before_reading() {
        let reads = Arc::new(AtomicUsize::new(0));
        let reader = detail::Reader::new({
            let reads = Arc::clone(&reads);
            move |_| {
                reads.fetch_add(1, Ordering::Relaxed);
                Ok((DetailStatus::Available, Value::Null))
            }
        });
        let request = |instance| {
            Request::builder()
                .uri("/detail/period/42")
                .header(INSTANCE_HEADER, instance)
                .body(Bytes::new())
                .unwrap()
        };
        let response =
            detail_reply(&request("old"), &reader, HeaderValue::from_static("new")).await;
        assert_eq!(response.status(), StatusCode::CONFLICT);
        assert_eq!(response.headers()[INSTANCE_HEADER], "new");
        assert_eq!(
            response.into_body().collect().await.unwrap().to_bytes(),
            br#"{"status":"restarted"}"#.as_slice()
        );
        assert_eq!(reads.load(Ordering::Relaxed), 0);

        let response =
            detail_reply(&request("new"), &reader, HeaderValue::from_static("new")).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[INSTANCE_HEADER], "new");
        assert_eq!(reads.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn dashboard_reports_age_of_the_cached_sample() {
        let service =
            DashboardService::bind(0, "fixture", |_| unreachable!(), |_, _, _| unreachable!())
                .unwrap();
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
