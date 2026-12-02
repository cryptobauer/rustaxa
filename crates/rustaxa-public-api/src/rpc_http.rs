//! JSON-RPC HTTP adapter over the shared native dispatcher.

use crate::http::{self, Listener};
use crate::metrics::{Connection, Metrics};
use crate::rpc::Dispatcher;
use bytes::Bytes;
use http_body_util::Full;
use hyper::{Method, Response, StatusCode};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Instant;

/// Binds JSON-RPC HTTP. Every POST returns the dispatcher's response.
/// Bind failure leaves the listener stopped and returns the socket error.
pub(crate) fn bind(
    address: SocketAddr,
    workers: usize,
    dispatcher: Arc<Dispatcher>,
    metrics: Option<Arc<Metrics>>,
    logs: Arc<http::Log>,
) -> std::io::Result<Listener> {
    http::Listener::bind_with_log(address, workers, Some(logs), move |request, remote| {
        let started = Instant::now();
        let mut response = Response::builder()
            .header("Access-Control-Allow-Origin", "*")
            .header(
                "Access-Control-Allow-Headers",
                "Accept, Accept-Language, Content-Language, Content-Type",
            )
            .header("Connection", "close");
        let body = match *request.method() {
            Method::POST => {
                response = response.header("Content-Type", "application/json");
                // The dispatcher returns the parse-error response for invalid JSON.
                let request = std::str::from_utf8(request.body()).unwrap_or_default();
                Bytes::from(dispatcher.dispatch(request))
            }
            Method::OPTIONS => {
                response = response
                    .status(StatusCode::NO_CONTENT)
                    .header("Allow", "OPTIONS, POST");
                Bytes::new()
            }
            _ => {
                response = response.status(StatusCode::METHOD_NOT_ALLOWED);
                Bytes::new()
            }
        };
        if let Some(metrics) = &metrics {
            let ip = http::client_ip(&request, remote);
            metrics.observe_request(request.body(), &ip, Connection::Http, started.elapsed());
        }
        std::future::ready(
            response
                .body(Full::new(body))
                .expect("static JSON-RPC response headers"),
        )
    })
}
