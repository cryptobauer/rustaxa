//! JSON-RPC HTTP adapter over the shared native dispatcher.

pub(crate) mod signals;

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
) -> std::io::Result<Listener> {
    let listener = Listener::bind_service(
        address,
        workers,
        http::Service::Rpc,
        metrics.clone(),
        move |request, remote| {
            let started = Instant::now();
            let mut response = Response::builder()
                .header("Access-Control-Allow-Origin", "*")
                .header(
                    "Access-Control-Allow-Headers",
                    "Accept, Accept-Language, Content-Language, Content-Type",
                )
                .header("Connection", "close");
            let mut protocol = None;
            let mut reply_signal = None;
            let body = match *request.method() {
                Method::POST => {
                    response = response.header("Content-Type", "application/json");
                    // The dispatcher returns the parse-error response for invalid JSON.
                    let input = std::str::from_utf8(request.body()).unwrap_or_default();
                    let (reply, result, signal) = dispatcher.dispatch_http(
                        input,
                        request
                            .extensions()
                            .get::<signals::RequestContext>()
                            .copied(),
                        request.extensions().get::<http::ObserveRequest>().is_some(),
                    );
                    protocol = result;
                    reply_signal = signal;
                    Bytes::from(reply)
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
            let mut response = response
                .body(Full::new(body))
                .expect("static JSON-RPC response headers");
            if let Some(protocol) = protocol {
                response.extensions_mut().insert(protocol);
            }
            if let Some(reply_signal) = reply_signal {
                response.extensions_mut().insert(reply_signal);
            }
            std::future::ready(response)
        },
    )?;
    http::Service::Rpc.listener_ready("http", listener.address());
    Ok(listener)
}
