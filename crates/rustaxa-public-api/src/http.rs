//! HTTP/1 socket lifecycle shared by the public wire services.

mod accept;
mod log;
mod rpc_limits;
#[cfg(test)]
mod tests;

pub(crate) use accept::AcceptStatus;
use log::RequestLog;
pub(crate) use log::{ProtocolResult, Service, Worker};
use rpc_limits::RpcLimits;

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
use tokio::sync::oneshot;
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
        // Let short RPC bursts wait in the kernel when all connection slots are in use.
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
                let rpc = matches!(service, Some(Service::Rpc))
                    .then(|| Arc::new(RpcLimits::new(workers.max(1))));
                runtime.block_on(serve(
                    listener,
                    stopped,
                    Arc::new(handler),
                    service,
                    metrics,
                    connection_limit,
                    rpc,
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
    rpc: Option<Arc<RpcLimits>>,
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
            accepted = listener.accept(), if rpc.as_ref().is_none_or(|rpc| connections.len() < rpc.connections) => {
                if let Some(accepts) = &mut accepts {
                    accepts.observe(&accepted, Instant::now);
                }
                if let Ok((stream, remote)) = accepted {
                    if connection_limit.is_some_and(|limit| connections.len() >= limit) {
                        continue;
                    }
                    let header_deadline = tokio::time::Instant::now() + Duration::from_secs(30);
                    let rpc_connection = (matches!(owner, Some(Service::Rpc)) && rpc_signals::enabled())
                        .then(|| rpc_signals::Connection::new(Instant::now()));
                    let handler = Arc::clone(&handler);
                    let rpc = rpc.clone();
                    let metrics = metrics.clone();
                    connections.spawn(async move {
                        let rpc_connection = rpc_connection.map(|mut connection| {
                            connection.start();
                            Mutex::new(connection)
                        });
                        let _active = if let Some(limits) = &rpc {
                            let Some(permit) = limits.begin_request(&stream, header_deadline).await else {
                                return;
                            };
                            Some(permit)
                        } else {
                            None
                        };
                        let (sent, sent_signal) = oneshot::channel();
                        let completion = Mutex::new(None);
                        let delivery = metrics.as_deref().map(Metrics::delivery);
                        let (reply_slot, reply_ready) = rpc.as_ref().map(|_| oneshot::channel()).unzip();
                        let reply_slot = Mutex::new(reply_slot);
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
                            let body = if let Some(rpc) = &rpc {
                                let expects_continue = parts.headers.get(hyper::header::EXPECT)
                                    .is_some_and(|value| value.as_bytes().eq_ignore_ascii_case(b"100-continue"));
                                rpc.read(body, expects_continue).await
                            } else {
                                let limit = connection_limit.map_or(REQUEST_LIMIT, |_| 0);
                                Limited::new(body, limit).collect().await
                                    .map(|body| (body.to_bytes(), None))
                                    .map_err(|_| StatusCode::PAYLOAD_TOO_LARGE)
                            };
                            if let Some(observation) = rpc_body {
                                parts.extensions.insert(observation.complete(body.is_ok()));
                            }
                            let mut response = match body {
                                Ok((body, _body_slot)) => {
                                    let input = Request::from_parts(parts, body);
                                    if let Some(rpc) = &rpc {
                                        let reply = rpc.reply_slot().await;
                                        let response = {
                                            let _permit = rpc.dispatch.acquire().await.expect("open RPC semaphore");
                                            // The handler runs synchronous dispatch before returning its future.
                                            tokio::task::block_in_place(|| handler(input, remote)).await
                                        };
                                        if let Some(ready) = reply_slot.lock().expect("HTTP reply slot").take() {
                                            let _ = ready.send(reply);
                                        }
                                        response
                                    } else {
                                        handler(input, remote).await
                                    }
                                }
                                Err(status) => Response::builder().status(status)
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
                        if rpc.is_some() {
                            let Some(remaining) = header_deadline.checked_duration_since(tokio::time::Instant::now()) else {
                                return;
                            };
                            builder.header_read_timeout(remaining).keep_alive(false)
                                .max_header_size(rpc_limits::HTTP_READ_BUFFER)
                                .max_buf_size(rpc_limits::HTTP_READ_BUFFER);
                        }
                        tokio::select! {
                            // Hold the reply slot until this one-response connection closes.
                            // Start the deadline after dispatch, so it cannot cancel a submission.
                            _ = async {
                                if let (Some(rpc), Some(reply_ready)) = (&rpc, reply_ready) {
                                    let _reply = reply_ready.await;
                                    tokio::time::sleep(rpc.io_timeout).await;
                                }
                            }, if rpc.is_some() => (),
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
