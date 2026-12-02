//! HTTP/1.1 upgrade validation and permessage-deflate negotiation.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::header::{
    CONNECTION, CONTENT_LENGTH, HOST, HeaderMap, HeaderName, SEC_WEBSOCKET_ACCEPT,
    SEC_WEBSOCKET_EXTENSIONS, SEC_WEBSOCKET_KEY, SEC_WEBSOCKET_VERSION, SERVER, TRANSFER_ENCODING,
    UPGRADE,
};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::upgrade::{OnUpgrade, Upgraded};
use hyper::{Method, Request, Response, StatusCode, Version};
use hyper_util::rt::{TokioIo, TokioTimer};
use sockudo_ws::DeflateWindowBits;
use sockudo_ws::deflate::{DeflateConfig, negotiate_server_deflate};
use sockudo_ws::handshake::generate_accept_key;
use std::convert::Infallible;
use std::future::ready;
use std::net::SocketAddr;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::sync::mpsc;

type Reply = Response<Full<Bytes>>;

// Preserve the server field clients receive from the legacy listener.
const SERVER_HEADER: &str = "Boost.Beast/356 websocket-server-async";

pub(super) struct Session {
    pub io: TokioIo<Upgraded>,
    pub peer: String,
    pub deflate: Option<DeflateConfig>,
}

struct Pending {
    upgrade: OnUpgrade,
    peer: String,
    deflate: Option<DeflateConfig>,
}

pub(super) async fn accept(stream: TcpStream, remote: SocketAddr) -> Option<Session> {
    let (negotiated, mut pending) = mpsc::channel(1);
    let service = service_fn(move |request| {
        ready(Ok::<_, Infallible>(respond(request, remote, &negotiated)))
    });
    http1::Builder::new()
        .title_case_headers(true)
        .auto_date_header(false)
        .timer(TokioTimer::new())
        .header_read_timeout(Duration::from_secs(30))
        .max_buf_size(8192)
        .serve_connection(TokioIo::new(stream), service)
        .with_upgrades()
        .await
        .ok()?;
    let Pending {
        upgrade,
        peer,
        deflate,
    } = pending.try_recv().ok()?;
    drop(pending);
    Some(Session {
        io: TokioIo::new(upgrade.await.ok()?),
        peer,
        deflate,
    })
}

fn respond(
    mut request: Request<Incoming>,
    remote: SocketAddr,
    negotiated: &mpsc::Sender<Pending>,
) -> Reply {
    let headers = request.headers();
    if request.method() != Method::GET
        || request.version() != Version::HTTP_11
        || !headers.get(HOST).is_some_and(|host| !host.is_empty())
        || !contains_token(headers, CONNECTION, "upgrade")
        || !contains_token(headers, UPGRADE, "websocket")
        || headers.contains_key(TRANSFER_ENCODING)
        || headers
            .get(CONTENT_LENGTH)
            .is_some_and(|length| length.as_bytes().iter().any(|&byte| byte != b'0'))
    {
        return reject(StatusCode::BAD_REQUEST);
    }
    let Some(key) = headers
        .get(SEC_WEBSOCKET_KEY)
        .and_then(|key| key.to_str().ok())
        .filter(|key| matches!(STANDARD.decode_slice(key, &mut [0; 18]), Ok(16)))
    else {
        return reject(StatusCode::BAD_REQUEST);
    };
    if headers
        .get(SEC_WEBSOCKET_VERSION)
        .is_none_or(|version| version != "13")
    {
        let mut reply = reject(StatusCode::UPGRADE_REQUIRED);
        reply
            .headers_mut()
            .insert(SEC_WEBSOCKET_VERSION, "13".parse().unwrap());
        return reply;
    }

    let mut reply = Response::builder()
        .status(StatusCode::SWITCHING_PROTOCOLS)
        .header(UPGRADE, "websocket")
        .header(CONNECTION, "Upgrade")
        .header(SEC_WEBSOCKET_ACCEPT, generate_accept_key(key));

    let policy = DeflateConfig {
        server_max_window_bits: DeflateWindowBits::Bits14,
        client_max_window_bits: DeflateWindowBits::Bits14,
        // Avoid an empty compressed frame after the compressor has flushed.
        compression_threshold: 1,
        ..DeflateConfig::default()
    };
    let deflate = headers
        .get_all(SEC_WEBSOCKET_EXTENSIONS)
        .iter()
        .filter_map(|offer| offer.to_str().ok())
        .find_map(|offer| negotiate_server_deflate(offer, &policy));
    if let Some(deflate) = &deflate {
        reply = reply.header(SEC_WEBSOCKET_EXTENSIONS, deflate.to_response_header());
    }
    let peer = headers
        .get("x-real-ip")
        .and_then(|value| value.to_str().ok())
        .filter(|value| !value.is_empty())
        .map_or_else(|| remote.ip().to_string(), str::to_owned);

    if negotiated
        .try_send(Pending {
            deflate: deflate.map(|negotiated| negotiated.config),
            peer,
            upgrade: hyper::upgrade::on(&mut request),
        })
        .is_err()
    {
        return reject(StatusCode::SERVICE_UNAVAILABLE);
    }

    reply
        .header(SERVER, SERVER_HEADER)
        .body(Full::default())
        .expect("valid WebSocket upgrade response")
}

fn contains_token(headers: &HeaderMap, header: HeaderName, token: &str) -> bool {
    headers
        .get_all(header)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .any(|value| value.trim().eq_ignore_ascii_case(token))
}

fn reject(status: StatusCode) -> Reply {
    Response::builder()
        .status(status)
        .header(CONNECTION, "close")
        .header(SERVER, SERVER_HEADER)
        .body(Full::default())
        .expect("valid WebSocket rejection response")
}
