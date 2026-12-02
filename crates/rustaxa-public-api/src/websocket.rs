//! WebSocket socket lifecycle and delivery of JSON-RPC replies and subscriptions.

mod events;
mod subscriptions;
mod upgrade;

#[cfg(test)]
mod tests;

pub use events::Events;

use futures_util::{Sink, SinkExt, Stream, StreamExt};
use socket2::{Domain, Protocol, Socket, Type};
use sockudo_ws::{CompressedWebSocketStream, Config, Message, WebSocketStream};
use std::io;
use std::net::{SocketAddr, TcpListener as StdListener};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{oneshot, watch};
use tokio::task::JoinSet;

use crate::http::{AcceptStatus, ProtocolResult, Service, Worker};
use crate::metrics::delivery::{
    Endpoint, ListenerKind, Outcome, Request as RequestMetric, WorkerKind,
};
use crate::metrics::{Connection, Metrics};
use crate::rpc::{Dispatcher, observe_reply, request};

const MAX_MESSAGE_BYTES: usize = 16 * 1024 * 1024;
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);
const DRAIN_TIMEOUT: Duration = Duration::from_millis(100);
const LAG_LOG_INTERVAL: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Eq, PartialEq)]
enum Phase {
    Running,
    Quiescing,
    Draining,
}

/// Owns the JSON-RPC WebSocket port and all pending and upgraded connections.
pub struct Listener {
    address: SocketAddr,
    stop: Option<oneshot::Sender<()>>,
    phase: watch::Sender<Phase>,
    thread: Option<JoinHandle<()>>,
}

impl Listener {
    /// Binds the WebSocket port and returns any socket or runtime startup error.
    /// All connections on the listener share the registered RPC methods.
    pub fn bind(
        address: SocketAddr,
        workers: usize,
        dispatcher: Arc<Dispatcher>,
    ) -> io::Result<Self> {
        Self::bind_with_metrics(address, workers, dispatcher, None)
    }

    /// Binds the WebSocket port and optionally records request duration in the node's collector.
    pub fn bind_with_metrics(
        address: SocketAddr,
        workers: usize,
        dispatcher: Arc<Dispatcher>,
        metrics: Option<Arc<Metrics>>,
    ) -> io::Result<Self> {
        Self::bind_with_events(
            address,
            workers,
            dispatcher,
            metrics,
            Arc::new(Events::default()),
        )
    }

    /// Binds the listener with the node's event source. The caller publishes
    /// native observations through `events` for all clients on the listener.
    pub fn bind_with_events(
        address: SocketAddr,
        workers: usize,
        dispatcher: Arc<Dispatcher>,
        metrics: Option<Arc<Metrics>>,
        events: Arc<Events>,
    ) -> io::Result<Self> {
        let socket = Socket::new(
            Domain::for_address(address),
            Type::STREAM,
            Some(Protocol::TCP),
        )?;
        socket.set_reuse_address(true)?;
        socket.set_nonblocking(true)?;
        socket.bind(&address.into())?;
        socket.listen(1024)?;
        let listener = StdListener::from(socket);
        let address = listener.local_addr()?;

        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(workers.max(1))
            .thread_name("public-ws")
            .enable_all()
            .build()?;
        let listener = {
            let _runtime = runtime.enter();
            TcpListener::from_std(listener)?
        };
        let (stop, stopped) = oneshot::channel();
        let (phase, phases) = watch::channel(Phase::Running);
        let rpc = Arc::new(Rpc {
            dispatcher,
            metrics,
            events,
            last_lag_log: Mutex::default(),
        });
        let thread = thread::Builder::new()
            .name("public-ws-accept".into())
            .spawn(move || {
                let _worker = Worker::new(WorkerKind::RpcWebSocket, rpc.metrics.clone());
                runtime.block_on(serve(listener, stopped, phases, rpc));
            })?;
        Service::Rpc.listener_ready("websocket", address);
        Ok(Self {
            address,
            stop: Some(stop),
            phase,
            thread: Some(thread),
        })
    }

    /// Returns the bound address, including the actual port when the caller requests port zero.
    pub fn address(&self) -> SocketAddr {
        self.address
    }

    /// Signals the accept loop and sessions to stop admitting RPC requests.
    /// Upgraded sessions can continue to send observations.
    pub(crate) fn quiesce(&self) {
        self.phase.send_if_modified(|phase| {
            if *phase != Phase::Running {
                return false;
            }
            *phase = Phase::Quiescing;
            true
        });
    }

    /// Drains queued notifications and joins the listener. Call after the last
    /// observation is queued. Cancels sessions still waiting on I/O at the deadline.
    pub(crate) fn finish(&mut self) {
        self.phase.send_replace(Phase::Draining);
        self.join();
    }

    /// Stops accepting connections, cancels sessions, and releases the port.
    /// Repeated calls do nothing.
    pub fn stop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        self.join();
    }

    fn join(&mut self) {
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

struct Rpc {
    dispatcher: Arc<Dispatcher>,
    metrics: Option<Arc<Metrics>>,
    events: Arc<Events>,
    last_lag_log: Mutex<Option<Instant>>,
}

impl Rpc {
    fn report_lag(&self) {
        if let Some(metrics) = &self.metrics {
            metrics.delivery().lag_disconnect();
        }
        if !tracing::enabled!(target: "rustaxa::rpc", tracing::Level::DEBUG) {
            return;
        }
        {
            let mut last = self.last_lag_log.lock().expect("WebSocket lag log");
            let now = Instant::now();
            if last.is_some_and(|previous| now.duration_since(previous) < LAG_LOG_INTERVAL) {
                return;
            }
            *last = Some(now);
        }
        tracing::debug!(target: "rustaxa::rpc", event = "websocket_subscription_lagged",
            transport = "websocket", "Disconnected WebSocket subscriber with a full queue");
    }
}

async fn serve(
    listener: TcpListener,
    mut stopped: oneshot::Receiver<()>,
    mut phase: watch::Receiver<Phase>,
    rpc: Arc<Rpc>,
) {
    let mut connections = JoinSet::new();
    let mut accepts = AcceptStatus::new(
        ListenerKind::RpcWebSocket,
        rpc.metrics.as_deref().map(Metrics::delivery),
    );
    let graceful = loop {
        tokio::select! {
            biased;
            _ = &mut stopped => break false,
            changed = phase.changed() => break changed.is_ok(),
            finished = connections.join_next(), if !connections.is_empty() => {
                if let Some(Err(error)) = finished
                    && error.is_panic()
                {
                    Service::Rpc.worker_exited("websocket", "connection");
                }
            },
            accepted = listener.accept() => {
                accepts.observe(&accepted, Instant::now);
                if let Ok((stream, remote)) = accepted {
                    connections.spawn(serve_connection(stream, remote, phase.clone(), Arc::clone(&rpc)));
                } else {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }
        }
    };
    drop(listener);
    drop(accepts);
    if graceful {
        tokio::select! {
            biased;
            _ = &mut stopped => (),
            Ok(_) = phase.wait_for(|phase| *phase == Phase::Draining) => {
                let _ = tokio::time::timeout(DRAIN_TIMEOUT, async {
                    while connections.join_next().await.is_some() {}
                }).await;
            }
        }
    }
    connections.shutdown().await;
}

async fn serve_connection(
    stream: TcpStream,
    remote: SocketAddr,
    mut phase: watch::Receiver<Phase>,
    rpc: Arc<Rpc>,
) {
    let upgraded = tokio::select! {
        biased;
        _ = phase.wait_for(|phase| *phase != Phase::Running) => return,
        session = upgrade::accept(stream, remote) => session,
    };
    let Some(upgrade::Session { io, peer, deflate }) = upgraded else {
        return;
    };
    let config = Config {
        max_message_size: MAX_MESSAGE_BYTES,
        max_frame_size: MAX_MESSAGE_BYTES,
        idle_timeout: 300,
        ping_interval: 150,
        pong_timeout: 0,
        ..Config::default()
    };
    if let Some(deflate) = deflate {
        let socket = CompressedWebSocketStream::server(io, config, deflate);
        serve_messages(socket, &rpc, &peer, phase).await;
    } else {
        let socket = WebSocketStream::server(io, config);
        serve_messages(socket, &rpc, &peer, phase).await;
    }
}

async fn serve_messages<S>(mut socket: S, rpc: &Rpc, peer: &str, mut phase: watch::Receiver<Phase>)
where
    S: Stream<Item = sockudo_ws::Result<Message>>
        + Sink<Message, Error = sockudo_ws::Error>
        + Unpin,
{
    let delivery = rpc.metrics.as_ref().map(|metrics| metrics.delivery());
    let _active_session = delivery.map(crate::metrics::delivery::Delivery::open_session);
    let mut session = rpc.events.attach();
    let lag_signal = loop {
        let draining = *phase.borrow_and_update() == Phase::Draining;
        let response = if draining {
            let Ok(delivery) = session.notifications.try_recv() else {
                let _ = socket.close().await;
                break None;
            };
            notification(&session, delivery)
        } else {
            tokio::select! {
                biased;
                cancelled = &mut session.lagged => break Some(cancelled),
                changed = phase.changed() => {
                    if changed.is_err() {
                        break None;
                    }
                    continue;
                },
                message = socket.next() => match message {
                    Some(Ok(Message::Text(bytes) | Message::Binary(bytes))) => {
                        let accepting = *phase.borrow() == Phase::Running;
                        if !accepting {
                            continue;
                        }
                        Some(dispatch_request(&bytes, rpc, peer, &session))
                    }
                    None | Some(Err(_) | Ok(Message::Close(_))) => break None,
                    _ => continue,
                },
                delivery = session.notifications.recv() => match delivery {
                    Some(delivery) => notification(&session, delivery),
                    None => break None,
                },
            }
        };
        let Some(Outbound { text, request }) = response else {
            continue;
        };

        tokio::select! {
            biased;
            cancelled = &mut session.lagged => break Some(cancelled),
            result = tokio::time::timeout(WRITE_TIMEOUT, socket.send(Message::text(text))) => {
                if !matches!(result, Ok(Ok(()))) {
                    break None;
                }
                if let Some((request, protocol)) = request {
                    request.complete(
                        protocol.outcome.unwrap_or(Outcome::Success),
                        protocol.rpc_items,
                    );
                }
            }
        }
    };
    if let Some(Ok(())) = lag_signal {
        rpc.report_lag();
    }
}

struct Outbound<'a> {
    text: String,
    request: Option<(RequestMetric<'a>, ProtocolResult)>,
}

fn notification(
    session: &events::Session<'_>,
    delivery: events::Delivery,
) -> Option<Outbound<'static>> {
    session.is_subscribed(delivery.id).then(|| Outbound {
        text: subscriptions::notification(delivery.id, &delivery.result),
        request: None,
    })
}

fn dispatch_request<'a>(
    bytes: &[u8],
    rpc: &'a Rpc,
    peer: &str,
    session: &events::Session<'_>,
) -> Outbound<'a> {
    let metrics = rpc.metrics.as_deref();
    let started = metrics.map(|metrics| metrics.delivery().start_request(Endpoint::RpcWebSocket));
    let reply = std::str::from_utf8(bytes)
        .ok()
        .and_then(request::parse)
        .map(|request| {
            session
                .handle(&request)
                .unwrap_or_else(|| rpc.dispatcher.dispatch_reply(&request))
        });
    let text = reply
        .as_ref()
        .map_or_else(String::new, serde_json::Value::to_string);
    let request = metrics.zip(started).map(|(metrics, request)| {
        metrics.observe_request(bytes, peer, Connection::WebSocket, request.elapsed());
        let protocol = reply.as_ref().map_or_else(
            || ProtocolResult {
                outcome: Some(Outcome::RpcError),
                ..ProtocolResult::default()
            },
            observe_reply,
        );
        (request, protocol)
    });
    Outbound { text, request }
}
