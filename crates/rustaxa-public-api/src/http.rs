//! HTTP/1 socket lifecycle shared by the public wire services.

mod accept;
mod log;
#[cfg(test)]
mod tests;

pub(crate) use accept::AcceptStatus;
use log::RequestLog;
pub(crate) use log::{ProtocolResult, Service, Worker};

use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use std::convert::Infallible;
use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tokio::net::TcpListener;
use tokio::sync::{Semaphore, oneshot};
use tokio::task::JoinSet;

use crate::metrics::Metrics;
use crate::metrics::delivery::Request as RequestMetric;
use crate::rpc_http::signals as rpc_signals;

const REQUEST_LIMIT: usize = 1024 * 1024;
type Reply = Response<Full<Bytes>>;

/// Called after the response bytes are flushed to the socket. Setting it
/// also closes the connection without adding a Connection header.
#[derive(Clone)]
pub(crate) struct CloseAfterResponseSent(pub Arc<dyn Fn() + Send + Sync>);

/// Collect protocol metadata for the response log or delivery metrics.
#[derive(Clone, Copy)]
pub(crate) struct ObserveRequest;

pub(crate) fn client_ip(request: &Request<Bytes>, remote: SocketAddr) -> String {
    request
        .headers()
        .get("X-Real-IP")
        .filter(|value| !value.is_empty())
        .map(|value| String::from_utf8_lossy(value.as_bytes()).into_owned())
        .unwrap_or_else(|| remote.ip().to_string())
}

/// Owns a bound HTTP/1 socket and its connection tasks.
pub struct Listener {
    address: SocketAddr,
    stop: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Listener {
    /// Bind before returning, so bind errors fail startup. The handler receives
    /// the full bounded body and the unauthenticated remote socket address.
    pub fn bind<F, ReplyFuture>(address: SocketAddr, workers: usize, handler: F) -> io::Result<Self>
    where
        F: Fn(Request<Bytes>, SocketAddr) -> ReplyFuture + Send + Sync + 'static,
        ReplyFuture: Future<Output = Reply> + Send + 'static,
    {
        Self::bind_inner(address, workers, None, None, handler, None)
    }

    pub(crate) fn bind_service<F, ReplyFuture>(
        address: SocketAddr,
        workers: usize,
        service: Service,
        metrics: Option<Arc<Metrics>>,
        handler: F,
    ) -> io::Result<Self>
    where
        F: Fn(Request<Bytes>, SocketAddr) -> ReplyFuture + Send + Sync + 'static,
        ReplyFuture: Future<Output = Reply> + Send + 'static,
    {
        Self::bind_inner(address, workers, Some(service), metrics, handler, None)
    }

    pub(crate) fn bind_read_only<F, ReplyFuture>(
        address: SocketAddr,
        handler: F,
    ) -> io::Result<Self>
    where
        F: Fn(Request<Bytes>, SocketAddr) -> ReplyFuture + Send + Sync + 'static,
        ReplyFuture: Future<Output = Reply> + Send + 'static,
    {
        Self::bind_inner(address, 1, None, None, handler, Some(32))
    }

    fn bind_inner<F, ReplyFuture>(
        address: SocketAddr,
        workers: usize,
        service: Option<Service>,
        metrics: Option<Arc<Metrics>>,
        handler: F,
        connection_limit: Option<usize>,
    ) -> io::Result<Self>
    where
        F: Fn(Request<Bytes>, SocketAddr) -> ReplyFuture + Send + Sync + 'static,
        ReplyFuture: Future<Output = Reply> + Send + 'static,
    {
        let socket = socket2::Socket::new(
            socket2::Domain::for_address(address),
            socket2::Type::STREAM,
            None,
        )?;
        socket.set_reuse_address(true)?;
        socket.bind(&address.into())?;
        // Synchronous RPC calls can stall the Tokio workers that drive accept readiness
        // during publication. Allow a burst of one-shot connections to wait in the kernel.
        let backlog = match service {
            Some(Service::Rpc) => 1024,
            _ => 128,
        };
        socket.listen(backlog)?;
        let listener: std::net::TcpListener = socket.into();
        listener.set_nonblocking(true)?;
        let address = listener.local_addr()?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(workers.max(1))
            .thread_name("public-http")
            .enable_all()
            .build()?;
        let listener = {
            let _runtime = runtime.enter();
            TcpListener::from_std(listener)?
        };
        let (stop, stopped) = oneshot::channel();
        let thread = thread::Builder::new()
            .name("public-http-accept".into())
            .spawn(move || {
                let _worker =
                    service.map(|service| Worker::new(service.http_worker(), metrics.clone()));
                let dispatch = matches!(service, Some(Service::Rpc))
                    .then(|| Arc::new(Semaphore::new(workers.max(1))));
                runtime.block_on(serve(
                    listener,
                    stopped,
                    Arc::new(handler),
                    service,
                    metrics,
                    connection_limit,
                    dispatch,
                ));
            })?;
        Ok(Self {
            address,
            stop: Some(stop),
            thread: Some(thread),
        })
    }

    /// Return the actual bound address, including an OS-assigned port.
    pub fn address(&self) -> SocketAddr {
        self.address
    }

    /// Close the socket and all live connections. Repeated calls do nothing.
    pub fn stop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.stop();
    }
}

async fn serve<F, ReplyFuture>(
    listener: TcpListener,
    mut stopped: oneshot::Receiver<()>,
    handler: Arc<F>,
    owner: Option<Service>,
    metrics: Option<Arc<Metrics>>,
    connection_limit: Option<usize>,
    dispatch: Option<Arc<Semaphore>>,
) where
    F: Fn(Request<Bytes>, SocketAddr) -> ReplyFuture + Send + Sync + 'static,
    ReplyFuture: Future<Output = Reply> + Send + 'static,
{
    let mut connections = JoinSet::new();
    let endpoint = owner.and_then(Service::endpoint);
    let mut accepts = owner.map(|owner| {
        AcceptStatus::new(
            owner.http_listener(),
            metrics.as_deref().map(Metrics::delivery),
        )
    });
    loop {
        tokio::select! {
            biased;
            _ = &mut stopped => break,
            finished = connections.join_next(), if !connections.is_empty() => {
                if let (Some(owner), Some(Err(error))) = (owner, finished)
                    && error.is_panic()
                {
                    owner.worker_exited("http", "connection");
                }
            },
            accepted = listener.accept() => {
                if let Some(accepts) = &mut accepts {
                    accepts.observe(&accepted, Instant::now);
                }
                if let Ok((stream, remote)) = accepted {
                    if connection_limit.is_some_and(|limit| connections.len() >= limit) {
                        continue;
                    }
                    let rpc_connection = (matches!(owner, Some(Service::Rpc)) && rpc_signals::enabled())
                        .then(|| rpc_signals::Connection::new(Instant::now()));
                    let handler = Arc::clone(&handler);
                    let dispatch = dispatch.clone();
                    let metrics = metrics.clone();
                    connections.spawn(async move {
                        let rpc_connection = rpc_connection.map(|mut connection| {
                            connection.start();
                            Mutex::new(connection)
                        });
                        let (sent, sent_signal) = oneshot::channel();
                        let completion = Mutex::new(None);
                        let delivery = metrics.as_deref().map(Metrics::delivery);
                        let service = service_fn(|request: Request<Incoming>| async {
                            let (mut parts, body) = request.into_parts();
                            let rpc_body = rpc_connection.as_ref().map(|connection| {
                                connection.lock().expect("HTTP connection observation")
                                    .headers(&parts.headers, parts.method == hyper::Method::POST)
                            });
                            let request = delivery.zip(endpoint)
                                .map(|(delivery, endpoint)| delivery.start_request(endpoint));
                            let log = owner.filter(|owner| owner.request_logs_enabled())
                                .map(|owner| RequestLog::new(owner, &parts.method));
                            if log.is_some() || request.is_some() {
                                parts.extensions.insert(ObserveRequest);
                            }
                            let request_limit = connection_limit.map_or(REQUEST_LIMIT, |_| 0);
                            let body = Limited::new(body, request_limit).collect().await;
                            if let Some(observation) = rpc_body {
                                parts.extensions.insert(observation.complete(body.is_ok()));
                            }
                            let mut response = match body {
                                Ok(body) => {
                                    let input = Request::from_parts(parts, body.to_bytes());
                                    if let Some(dispatch) = &dispatch {
                                        // RPC dispatch runs before the handler returns its future.
                                        // Keep socket I/O live while limiting synchronous calls to the worker count.
                                        let _permit = dispatch.acquire().await.expect("open RPC semaphore");
                                        tokio::task::block_in_place(|| handler(input, remote)).await
                                    } else {
                                        handler(input, remote).await
                                    }
                                }
                                Err(_) => Response::builder().status(413)
                                    .header(hyper::header::CONNECTION, "close")
                                    .body(Full::default()).expect("static error response"),
                            };
                            let close = response.extensions_mut().remove::<CloseAfterResponseSent>();
                            let rpc_reply = response.extensions_mut().remove::<rpc_signals::Reply>()
                                .map(rpc_signals::PendingReply::new);
                            *completion.lock().expect("HTTP response completion") =
                                (close.is_some() || log.is_some() || request.is_some() || rpc_reply.is_some()).then(|| Completion {
                                    rpc_reply,
                                    close,
                                    log,
                                    request,
                                    status: response.status(),
                                    protocol: response.extensions_mut().remove::<ProtocolResult>().unwrap_or_default(),
                                });
                            Ok::<_, Infallible>(response)
                        });
                        let io = ResponseSocket {
                            io: TokioIo::new(stream),
                            completion: &completion,
                            sent: Some(sent),
                            wrote_bytes: false,
                        };
                        let mut builder = http1::Builder::new();
                        builder.title_case_headers(true)
                            .auto_date_header(false)
                            .timer(TokioTimer::new())
                            .header_read_timeout(Duration::from_secs(30));
                        tokio::select! {
                            _ = builder.serve_connection(io, service) => (),
                            _ = tokio::time::sleep(Duration::from_secs(10)), if connection_limit.is_some() => (),
                            _ = sent_signal => (),
                        }
                    });
                } else {
                    // Limit retries when the listener or process cannot accept a socket.
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }
        }
    }
    drop(listener);
    drop(accepts);
    connections.shutdown().await;
}

struct Completion<'a> {
    rpc_reply: Option<rpc_signals::PendingReply>,
    close: Option<CloseAfterResponseSent>,
    log: Option<RequestLog>,
    request: Option<RequestMetric<'a>>,
    status: StatusCode,
    protocol: ProtocolResult,
}

/// Completes a request after the bounded response flushes to the socket.
struct ResponseSocket<'a, 'metric> {
    io: TokioIo<tokio::net::TcpStream>,
    completion: &'a Mutex<Option<Completion<'metric>>>,
    sent: Option<oneshot::Sender<()>>,
    wrote_bytes: bool,
}

impl ResponseSocket<'_, '_> {
    fn record_write_error(&self) {
        let reply = self
            .completion
            .lock()
            .expect("HTTP response completion")
            .as_mut()
            .and_then(|completion| completion.rpc_reply.take());
        if let Some(reply) = reply {
            reply.finish(false);
        }
    }
}

impl hyper::rt::Read for ResponseSocket<'_, '_> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: hyper::rt::ReadBufCursor<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_read(cx, buf)
    }
}

impl hyper::rt::Write for ResponseSocket<'_, '_> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let result = Pin::new(&mut self.io).poll_write(cx, buf);
        if matches!(result, Poll::Ready(Ok(count)) if count != 0) {
            self.wrote_bytes = true;
        } else if matches!(result, Poll::Ready(Err(_))) {
            self.record_write_error();
        }
        result
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let result = Pin::new(&mut self.io).poll_flush(cx);
        if matches!(result, Poll::Ready(Err(_))) {
            self.record_write_error();
        }
        if matches!(result, Poll::Ready(Ok(()))) && std::mem::take(&mut self.wrote_bytes) {
            let completion = self
                .completion
                .lock()
                .expect("HTTP response completion")
                .take();
            if let Some(Completion {
                rpc_reply,
                close,
                log,
                request,
                status,
                protocol,
            }) = completion
            {
                if let Some(reply) = rpc_reply {
                    reply.finish(true);
                }
                if let Some(request) = request {
                    request.complete(protocol.outcome(status), protocol.rpc_items);
                }
                if let Some(close) = close {
                    (close.0)();
                    if let Some(sent) = self.sent.take() {
                        let _ = sent.send(());
                    }
                }
                if let Some(log) = log {
                    log.completed(status, protocol);
                }
            }
        }
        result
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_shutdown(cx)
    }
}
