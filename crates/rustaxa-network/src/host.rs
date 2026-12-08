//! Accepts authenticated sockets and schedules owned packets for one native consumer.

#[cfg(feature = "packet_pipeline_bench")]
mod benchmark;
mod bind;
mod connection_metrics;
mod connections;
mod deferred_writer;
mod ingress;
mod pressure;
mod queue;
mod shutdown;
#[cfg(test)]
mod tests;

use std::{
    collections::{HashMap, VecDeque},
    net::{SocketAddr, TcpListener, TcpStream},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, SyncSender, sync_channel},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use rustaxa_types::ethereum::NodeId;
use secp256k1::SecretKey;

use crate::{
    events::{NetworkEvent, PacketSource},
    packet::PacketType,
    peers::{PeerRef, PeerRegistry},
    telemetry::PacketCollector,
    transport::{PacketWriteOutcome, Session, SessionInfo, SessionReader, SessionWriter},
};

#[cfg(feature = "packet_pipeline_bench")]
pub use self::benchmark::{BenchmarkAdmission, BenchmarkIngress, BenchmarkWriter};
pub use self::bind::{HostConfig, SocketSettings};
pub use self::connection_metrics::{
    ConnectionDirectionMetrics, ConnectionMetrics, ConnectionMetricsSnapshot,
};
use self::connection_metrics::{Direction, Outcome};
use self::connections::HandshakeSource;
pub use self::deferred_writer::{DeferredWriteCompletion, MAX_DEFERRED_SYNC_WRITES};
use self::ingress::{IngressFault, SessionIngress};
pub use self::pressure::PressureConfig;
use self::pressure::{Pressure, Processing};
use self::queue::PacketQueue;
use self::shutdown::PendingSocket;
pub use self::shutdown::SocketShutdown;

const POLL_INTERVAL: Duration = Duration::from_millis(10);

/// Lifecycle and packet events for the sole application consumer.
pub enum HostEvent {
    /// A peer session opened and awaits initial status admission.
    Open(PeerRef, SessionInfo),
    /// An owned packet ready for a current-session check before dispatch.
    Packet(NetworkEvent),
    /// This exact session stopped accepting packets.
    Close {
        /// Connection that stopped accepting packets.
        peer: PeerRef,
        /// A fixed-width control packet exceeded its transport bound.
        malicious: bool,
    },
}

struct Pending {
    cancel: Arc<Mutex<PendingSocket>>,
    target: Option<NodeId>,
    direction: Direction,
    worker: JoinHandle<Result<Session>>,
}

type ReaderWorker = JoinHandle<Option<(SessionReader, IngressFault)>>;

struct Active {
    peer: PeerRef,
    ready: Arc<AtomicBool>,
    lane: u32,
    alive: Arc<AtomicBool>,
    fault_due: Arc<AtomicBool>,
    processing: Arc<Processing>,
    io: ActiveIo,
}

#[cfg_attr(
    feature = "packet_pipeline_bench",
    expect(
        clippy::large_enum_variant,
        reason = "Keep the socket writer inline in the active session."
    )
)]
enum ActiveIo {
    Socket(SocketIo),
    #[cfg(feature = "packet_pipeline_bench")]
    Benchmark(Arc<benchmark::BenchmarkSession>),
}

struct SocketIo {
    direction: Direction,
    writer: Option<SessionWriter>,
    deferred: Option<deferred_writer::DeferredWrite>,
    worker: ReaderWorker,
    pong_due: Arc<AtomicBool>,
    cancellation: Arc<Mutex<PendingSocket>>,
}

enum HostIo {
    Socket {
        listener: TcpListener,
        secret: SecretKey,
        local_node: NodeId,
    },
    #[cfg(feature = "packet_pipeline_bench")]
    Benchmark(BenchmarkWriter),
}

/// Owns socket workers and ordered writes. Dropping it closes sockets, joins
/// all workers, and releases queued packet storage.
pub struct SocketHost {
    io: HostIo,
    address: SocketAddr,
    max_peers: usize,
    registry: Arc<PeerRegistry>,
    deep_sync: Arc<AtomicBool>,
    packets: Arc<PacketQueue>,
    packet_collector: Option<Arc<PacketCollector>>,
    pending: Vec<Pending>,
    active: HashMap<NodeId, Active>,
    idle_sync_writers: Vec<deferred_writer::WriterWorker>,
    deferred_writer_usage: deferred_writer::WriterUsage,
    lifecycle: VecDeque<HostEvent>,
    wake: SyncSender<()>,
    wakeups: Receiver<()>,
    shutdown: SocketShutdown,
    connection_metrics: ConnectionMetrics,
    pressure: Arc<Pressure>,
}

impl SocketHost {
    /// Returns the bound TCP address, including the selected port.
    ///
    /// A benchmark host returns the unspecified address with port zero.
    pub fn address(&self) -> SocketAddr {
        self.address
    }

    /// Gives the application a stop signal that does not need the scheduler lock.
    pub fn shutdown_handle(&self) -> SocketShutdown {
        self.shutdown.clone()
    }

    /// Shares connection counters without sharing the socket scheduler lock.
    pub fn connection_metrics(&self) -> ConnectionMetrics {
        self.connection_metrics.clone()
    }

    /// Sets overload handling before the host starts accepting sockets.
    pub fn configure_pressure(&mut self, config: PressureConfig) {
        assert!(self.active.is_empty() && self.pending.is_empty());
        self.pressure = Arc::new(Pressure::new(config));
    }

    /// Enables packet observations before the host accepts sockets.
    pub fn configure_packet_collector(&mut self, collector: Option<Arc<PacketCollector>>) {
        assert!(self.active.is_empty() && self.pending.is_empty());
        self.packet_collector = collector;
    }

    /// Publishes ready-peer counts for v5 and v6 to the pressure gate.
    pub fn set_ready_counts(&self, counts: [usize; 2]) {
        self.pressure.set_ready(counts);
    }

    /// Charges native packet processing to the same active session.
    pub fn record_processing(&self, peer: &PeerRef, elapsed: Duration) {
        if let Some(active) = self
            .active
            .get(&peer.node)
            .filter(|session| session.peer == *peer)
        {
            active
                .processing
                .record(elapsed, self.pressure.config.peer_time_window);
        }
    }

    /// Polls for one event. When idle, waits briefly for socket work or new connections.
    pub fn poll(&mut self) -> Result<Option<HostEvent>> {
        self.poll_ready(true)
    }

    /// Polls the queues while preserving the native PBFT sync barrier for proposal bundles.
    pub fn poll_ready(&mut self, allow_proposals: bool) -> Result<Option<HostEvent>> {
        let event = self.try_poll_ready(allow_proposals)?;
        if event.is_none() {
            let _ = self.wakeups.recv_timeout(POLL_INTERVAL);
        }
        Ok(event)
    }

    /// Polls ready work without waiting on idle sockets.
    pub fn try_poll_ready(&mut self, allow_proposals: bool) -> Result<Option<HostEvent>> {
        self.try_poll_filtered(allow_proposals, |_| true)
    }

    /// Polls lifecycle work and packets whose application consumers can accept more work.
    pub fn try_poll_filtered(
        &mut self,
        allow_proposals: bool,
        can_dispatch: impl Fn(PacketType) -> bool,
    ) -> Result<Option<HostEvent>> {
        self.try_poll_sources(allow_proposals, |source| can_dispatch(source.packet_type))
    }

    /// Polls lifecycle work and packets selected by exact source.
    pub fn try_poll_sources(
        &mut self,
        allow_proposals: bool,
        can_dispatch: impl Fn(&PacketSource) -> bool,
    ) -> Result<Option<HostEvent>> {
        self.refresh_deferred_write_age();
        if self.lifecycle.is_empty() {
            self.reap_sessions();
            self.accept_connections()?;
            self.start_sessions();
        }
        if let Some(event) = self.lifecycle.pop_front() {
            return Ok(Some(event));
        }
        if let Some(packet) = self
            .packets
            .pop(self.packet_collector.as_deref(), |source| {
                !self.accepts(source)
                    || (can_dispatch(source)
                        && (allow_proposals
                            || source.packet_type != PacketType::PbftBlocksBundlePacket))
            })
        {
            return Ok(Some(HostEvent::Packet(packet)));
        }
        Ok(None)
    }

    /// Sends a base-protocol health check to each active connection.
    pub fn ping_all(&mut self) {
        for session in self.active.values_mut() {
            match &mut session.io {
                ActiveIo::Socket(socket) => {
                    if session.alive.load(Ordering::Acquire)
                        && let Some(writer) = &mut socket.writer
                        && writer.send_ping().is_err()
                    {
                        session.alive.store(false, Ordering::Release);
                        log_disconnect(&session.peer, "ping_failed", None, None);
                    }
                }
                #[cfg(feature = "packet_pipeline_bench")]
                ActiveIo::Benchmark(_) => {}
            }
        }
    }

    /// Registers the consumer that ingress wakes when a priority lane becomes nonempty.
    pub fn register_packet_scheduler(&self) -> Result<()> {
        self.packets.register_scheduler()
    }

    /// Returns the current number of queued packets across all lanes.
    pub fn queued_packets(&self) -> usize {
        self.packets.len()
    }

    /// Updates the receipt gate for packets that do not participate in PBFT catch-up.
    pub fn set_deep_sync(&self, deep: bool) {
        self.deep_sync.store(deep, Ordering::Release);
    }

    /// Starts one EIP-8 dial when a slot is free and no dial for this identity is pending.
    pub fn dial(&mut self, peer: NodeId, address: SocketAddr) -> Result<bool> {
        let local_node = match &self.io {
            HostIo::Socket { local_node, .. } => *local_node,
            #[cfg(feature = "packet_pipeline_bench")]
            HostIo::Benchmark(_) => return Ok(false),
        };
        if self.active.len() + self.pending.len() >= self.max_peers
            || self.active.contains_key(&peer)
            || self
                .pending
                .iter()
                .any(|pending| pending.target == Some(peer))
            || peer == local_node
        {
            return Ok(false);
        }
        self.start_handshake(HandshakeSource::Outbound { peer, address })?;
        Ok(true)
    }

    /// Checks the exact live session and its status readiness before borrowing a payload.
    pub fn accepts(&self, source: &PacketSource) -> bool {
        self.is_live(&source.peer)
            && self
                .registry
                .accepts(&source.peer, source.packet_type)
                .unwrap_or(false)
    }

    /// Checks if the same authenticated connection can still receive effects.
    pub fn is_live(&self, peer: &PeerRef) -> bool {
        self.active.get(&peer.node).is_some_and(|session| {
            session.peer == *peer
                && match &session.io {
                    ActiveIo::Socket(_) => {
                        session.alive.load(Ordering::Acquire)
                            && !session.fault_due.load(Ordering::Acquire)
                    }
                    #[cfg(feature = "packet_pipeline_bench")]
                    ActiveIo::Benchmark(benchmark) => !benchmark.stopped(),
                }
        })
    }

    /// Allows the same connection to send non-status packets after initial admission.
    pub fn mark_ready(&self, peer: &PeerRef) -> Result<()> {
        ensure!(self.is_live(peer), "network session closed during status");
        self.registry.mark_ready(peer)?;
        let active = self.active.get(&peer.node).expect("live session");
        if !active.ready.swap(true, Ordering::Release) {
            match &active.io {
                ActiveIo::Socket(socket) => {
                    self.connection_metrics
                        .record(socket.direction, Outcome::Usable);
                    socket.worker.thread().unpark();
                }
                #[cfg(feature = "packet_pipeline_bench")]
                ActiveIo::Benchmark(_) => {}
            }
        }
        Ok(())
    }

    /// Stops packet dispatch for a live session while its disconnect effect is pending.
    pub fn mark_malicious(&self, peer: &PeerRef) {
        let _ = self.registry.mark_malicious(peer);
    }

    /// Writes the complete packet through the ordered writer of the exact session.
    ///
    /// A missing, replaced, or failed socket returns an error. The writer
    /// closes on I/O failure so an incomplete frame cannot be resumed.
    pub fn send(&mut self, peer: &PeerRef, kind: PacketType, payload: &[u8]) -> Result<()> {
        self.send_with_status(peer, kind, payload).1
    }

    /// Returns the local writer outcome and send result. An expired session has no writer outcome.
    pub fn send_with_status(
        &mut self,
        peer: &PeerRef,
        kind: PacketType,
        payload: &[u8],
    ) -> (Option<PacketWriteOutcome>, Result<()>) {
        if !self.is_live(peer) {
            return (
                None,
                Err(anyhow::anyhow!("network send target session expired")),
            );
        }
        let session = self.active.get_mut(&peer.node).expect("live session");
        #[cfg(not(feature = "packet_pipeline_bench"))]
        let ActiveIo::Socket(socket) = &mut session.io;
        #[cfg(feature = "packet_pipeline_bench")]
        let socket = match &mut session.io {
            ActiveIo::Socket(socket) => socket,
            ActiveIo::Benchmark(benchmark) => {
                let HostIo::Benchmark(writer) = &mut self.io else {
                    unreachable!("benchmark session on a socket host");
                };
                return benchmark.send(writer, kind, payload);
            }
        };
        let Some(writer) = &mut socket.writer else {
            return (
                Some(PacketWriteOutcome::Rejected),
                Err(std::io::Error::from(std::io::ErrorKind::WouldBlock).into()),
            );
        };
        let (outcome, result) = writer.send_packet_with_status(kind, payload);
        if outcome == PacketWriteOutcome::Written
            && let Some(collector) = &self.packet_collector
        {
            collector.outbound(session.lane, kind);
        }
        (Some(outcome), result.map(|_| ()))
    }

    /// Sends a disconnect to the exact connection and cancels its reader.
    pub fn disconnect(&mut self, peer: &PeerRef, reason: u8) {
        if self.is_live(peer) {
            let session = self.active.get_mut(&peer.node).expect("live session");
            match &mut session.io {
                ActiveIo::Socket(socket) => {
                    session.alive.store(false, Ordering::Release);
                    log_disconnect(peer, "local_disconnect", Some(reason), None);
                    if let Some(writer) = &mut socket.writer {
                        let _ = writer.send_disconnect(reason);
                        let _ = writer.close();
                    } else {
                        socket.interrupt();
                    }
                }
                #[cfg(feature = "packet_pipeline_bench")]
                ActiveIo::Benchmark(benchmark) => {
                    benchmark.stop();
                }
            }
        }
    }

    fn reap_sessions(&mut self) {
        for (_, session) in self.active.extract_if(|_, session| session.should_reap()) {
            let malicious = match session.io {
                ActiveIo::Socket(socket) => socket.finish(&session.peer, &session.fault_due),
                #[cfg(feature = "packet_pipeline_bench")]
                ActiveIo::Benchmark(benchmark) => benchmark.stop(),
            };
            let _ = self.registry.disconnect_session(&session.peer);
            self.lifecycle.push_back(HostEvent::Close {
                peer: session.peer,
                malicious,
            });
        }
    }
}

impl Active {
    fn should_reap(&mut self) -> bool {
        match &mut self.io {
            ActiveIo::Socket(socket) => {
                if let Some(writer) = &mut socket.writer
                    && socket.pong_due.swap(false, Ordering::AcqRel)
                    && self.alive.load(Ordering::Acquire)
                    && writer.send_pong().is_err()
                {
                    self.alive.store(false, Ordering::Release);
                    log_disconnect(&self.peer, "pong_failed", None, None);
                }
                let closed = !self.alive.load(Ordering::Acquire)
                    || self.fault_due.load(Ordering::Acquire)
                    || socket.worker.is_finished();
                if closed && socket.deferred.is_some() {
                    socket.interrupt();
                    return false;
                }
                closed
            }
            #[cfg(feature = "packet_pipeline_bench")]
            ActiveIo::Benchmark(benchmark) => benchmark.stopped(),
        }
    }
}

impl SocketIo {
    fn finish(self, peer: &PeerRef, fault_due: &AtomicBool) -> bool {
        let mut writer = self.writer;
        if let Some(writer) = &writer
            && !self.worker.is_finished()
            && !fault_due.load(Ordering::Acquire)
        {
            let _ = writer.close();
        }
        let mut malicious = false;
        if let Ok(Some((_reader, fault))) = self.worker.join() {
            let reason = match fault {
                IngressFault::PendingTraffic => "status_required",
                IngressFault::OversizedControl => "oversized_control_packet",
                IngressFault::QueuePressure => "packet_queue_pressure",
            };
            log_disconnect(peer, reason, None, None);
            malicious = matches!(fault, IngressFault::OversizedControl);
            if let Some(writer) = &mut writer {
                let _ = writer.send_disconnect(if malicious { 2 } else { 0x10 });
            }
        }
        if let Some(writer) = &writer {
            let _ = writer.close();
        }
        malicious
    }
}

impl Drop for SocketHost {
    fn drop(&mut self) {
        self.shutdown.stop();
        for session in self.active.values() {
            match &session.io {
                ActiveIo::Socket(socket) => {
                    session.alive.store(false, Ordering::Release);
                    if let Some(writer) = &socket.writer {
                        let _ = writer.close();
                    }
                }
                #[cfg(feature = "packet_pipeline_bench")]
                ActiveIo::Benchmark(benchmark) => {
                    benchmark.stop();
                }
            }
        }
        for pending in self.pending.drain(..) {
            let _ = pending.worker.join();
        }
        for (_, session) in self.active.drain() {
            match session.io {
                ActiveIo::Socket(socket) => {
                    drop(socket.deferred);
                    let _ = socket.worker.join();
                }
                #[cfg(feature = "packet_pipeline_bench")]
                ActiveIo::Benchmark(_) => {
                    let _ = self.registry.disconnect_session(&session.peer);
                }
            }
        }
        self.idle_sync_writers.clear();
        self.deferred_writer_usage = Default::default();
        self.observe_deferred_writes();
        self.packets.clear();
        if let Some(collector) = &self.packet_collector {
            for priority in 0..3 {
                collector.set_depth(priority, 0);
            }
        }
    }
}

fn log_disconnect(
    peer: &PeerRef,
    reason: &str,
    reason_code: Option<u8>,
    error: Option<&anyhow::Error>,
) {
    tracing::debug!(target: "rustaxa::network", event = "peer_disconnected",
        peer = %format_args!("{:#x}", peer.node.0), session = peer.session.0, reason, reason_code,
        error = error.map(tracing::field::display), "Peer disconnected");
}
