//! HTTP/1 socket lifecycle shared by the public wire services.

mod log;
pub(crate) use log::Log;

use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Request, Response};
use hyper_util::rt::{TokioIo, TokioTimer};
use std::convert::Infallible;
use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio::task::JoinSet;

const REQUEST_LIMIT: usize = 1024 * 1024;
type Reply = Response<Full<Bytes>>;

/// Called after the response bytes are flushed to the socket. Setting it
/// also closes the connection without adding a Connection header.
#[derive(Clone)]
pub(crate) struct CloseAfterResponseSent(pub Arc<dyn Fn() + Send + Sync>);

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
        Self::bind_with_log(address, workers, None, handler)
    }

    pub(crate) fn bind_with_log<F, ReplyFuture>(
        address: SocketAddr,
        workers: usize,
        log: Option<Arc<Log>>,
        handler: F,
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
        socket.listen(128)?;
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
            .spawn(move || runtime.block_on(serve(listener, stopped, Arc::new(handler), log)))?;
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
    log: Option<Arc<Log>>,
) where
    F: Fn(Request<Bytes>, SocketAddr) -> ReplyFuture + Send + Sync + 'static,
    ReplyFuture: Future<Output = Reply> + Send + 'static,
{
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            biased;
            _ = &mut stopped => break,
            _ = connections.join_next(), if !connections.is_empty() => (),
            accepted = listener.accept() => match accepted {
                Ok((stream, remote)) => {
                    let handler = Arc::clone(&handler);
                    let log = log.clone();
                    connections.spawn(async move {
                        let (sent, sent_signal) = oneshot::channel();
                        let completion = Mutex::new(None);
                        let request_read = AtomicBool::new(false);
                        let service = service_fn(|request: Request<Incoming>| async {
                            let (parts, body) = request.into_parts();
                            let mut response = match Limited::new(body, REQUEST_LIMIT).collect().await {
                                Ok(body) => {
                                    request_read.store(true, Ordering::Relaxed);
                                    let bytes = body.to_bytes();
                                    if let Some(log) = &log { log.request(&bytes); }
                                    handler(Request::from_parts(parts, bytes), remote).await
                                }
                                Err(_) => Response::builder().status(413)
                                    .header(hyper::header::CONNECTION, "close")
                                    .body(Full::default()).expect("static error response"),
                            };
                            *completion.lock().expect("HTTP response completion") =
                                response.extensions_mut().remove::<CloseAfterResponseSent>();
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
                            _ = sent_signal => (),
                        }
                        if let Some(log) = &log
                            && !request_read.load(Ordering::Relaxed)
                        {
                            log.read_failed();
                        }

                    });
                }
                Err(_) => {
                    // Limit retries when the listener or process cannot accept a socket.
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }
        }
    }
    drop(listener);
    connections.shutdown().await;
}

/// Observes the flush of a complete bounded response before the connection
/// task closes the socket. A failed or interrupted write leaves no record.
struct ResponseSocket<'a> {
    io: TokioIo<tokio::net::TcpStream>,
    completion: &'a Mutex<Option<CloseAfterResponseSent>>,
    sent: Option<oneshot::Sender<()>>,
    wrote_bytes: bool,
}

impl hyper::rt::Read for ResponseSocket<'_> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: hyper::rt::ReadBufCursor<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_read(cx, buf)
    }
}

impl hyper::rt::Write for ResponseSocket<'_> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let result = Pin::new(&mut self.io).poll_write(cx, buf);
        if matches!(result, Poll::Ready(Ok(count)) if count != 0) {
            self.wrote_bytes = true;
        }
        result
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let result = Pin::new(&mut self.io).poll_flush(cx);
        if matches!(result, Poll::Ready(Ok(()))) && std::mem::take(&mut self.wrote_bytes) {
            let completion = self
                .completion
                .lock()
                .expect("HTTP response completion")
                .take();
            if let Some(completion) = completion {
                (completion.0)();
                if let Some(sent) = self.sent.take() {
                    let _ = sent.send(());
                }
            }
        }
        result
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_shutdown(cx)
    }
}
