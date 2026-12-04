//! Accepts authenticated sockets and schedules owned packets for one native consumer.

mod bind;
mod connection_metrics;
mod connections;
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
    telemetry::{PacketCollector, PacketOutcome},
    transport::{Message, PacketWriteOutcome, Session, SessionInfo, SessionReader, SessionWriter},
};

pub use self::bind::{HostConfig, SocketSettings};
pub use self::connection_metrics::{
    ConnectionDirectionMetrics, ConnectionMetrics, ConnectionMetricsSnapshot,
};
use self::connection_metrics::{Direction, Outcome};
use self::connections::HandshakeSource;
pub use self::pressure::PressureConfig;
use self::pressure::{Pressure, Processing};
use self::queue::PacketQueue;
use self::shutdown::PendingSocket;
pub use self::shutdown::SocketShutdown;

const POLL_INTERVAL: Duration = Duration::from_millis(10);

/// Lifecycle and packet events for the sole application consumer.
pub enum HostEvent {
    /// A socket finished authentication and awaits initial status admission.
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
    direction: Direction,
    ready: Arc<AtomicBool>,
    writer: SessionWriter,
    lane: u32,
    worker: ReaderWorker,
    alive: Arc<AtomicBool>,
    fault_due: Arc<AtomicBool>,
    pong_due: Arc<AtomicBool>,
    processing: Arc<Processing>,
    _cancellation: Arc<Mutex<PendingSocket>>,
}

/// Owns socket workers and ordered writes. Dropping it closes sockets, joins
/// all workers, and releases queued packet storage.
pub struct SocketHost {
    listener: TcpListener,
    address: SocketAddr,
    secret: SecretKey,
    local_node: NodeId,
    max_peers: usize,
    registry: Arc<PeerRegistry>,
    deep_sync: Arc<AtomicBool>,
    packets: Arc<PacketQueue>,
    packet_collector: Option<Arc<PacketCollector>>,
    pending: Vec<Pending>,
    active: HashMap<NodeId, Active>,
    lifecycle: VecDeque<HostEvent>,
    wake: SyncSender<()>,
    wakeups: Receiver<()>,
    shutdown: SocketShutdown,
    connection_metrics: ConnectionMetrics,
    pressure: Arc<Pressure>,
}

impl SocketHost {
    /// Returns the bound TCP address, including the selected port.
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
                    || (can_dispatch(source.packet_type)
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
            if session.alive.load(Ordering::Acquire) && session.writer.send_ping().is_err() {
                session.alive.store(false, Ordering::Release);
                log_disconnect(&session.peer, "ping_failed", None, None);
            }
        }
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
        if self.active.len() + self.pending.len() >= self.max_peers
            || self.active.contains_key(&peer)
            || self
                .pending
                .iter()
                .any(|pending| pending.target == Some(peer))
            || peer == self.local_node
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
                && session.alive.load(Ordering::Acquire)
                && !session.fault_due.load(Ordering::Acquire)
        })
    }

    /// Allows the same connection to send non-status packets after initial admission.
    pub fn mark_ready(&self, peer: &PeerRef) -> Result<()> {
        ensure!(self.is_live(peer), "network session closed during status");
        self.registry.mark_ready(peer)?;
        let active = self.active.get(&peer.node).expect("live session");
        if !active.ready.swap(true, Ordering::Release) {
            self.connection_metrics
                .record(active.direction, Outcome::Usable);
            active.worker.thread().unpark();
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
        let (outcome, result) = session.writer.send_packet_with_status(kind, payload);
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
            session.alive.store(false, Ordering::Release);
            log_disconnect(peer, "local_disconnect", Some(reason), None);
            let _ = session.writer.send_disconnect(reason);
            let _ = session.writer.close();
        }
    }

    fn reap_sessions(&mut self) {
        for (_, session) in self.active.extract_if(|_, session| {
            if session.pong_due.swap(false, Ordering::AcqRel)
                && session.alive.load(Ordering::Acquire)
                && session.writer.send_pong().is_err()
            {
                session.alive.store(false, Ordering::Release);
                log_disconnect(&session.peer, "pong_failed", None, None);
            }
            !session.alive.load(Ordering::Acquire)
                || session.fault_due.load(Ordering::Acquire)
                || session.worker.is_finished()
        }) {
            let mut writer = session.writer;
            let finished =
                session.worker.is_finished() || session.fault_due.load(Ordering::Acquire);
            if !finished {
                let _ = writer.close();
            }
            let mut malicious = false;
            if let Ok(Some((_reader, fault))) = session.worker.join() {
                let reason = match fault {
                    IngressFault::PendingTraffic => "status_required",
                    IngressFault::OversizedControl => "oversized_control_packet",
                    IngressFault::QueuePressure => "packet_queue_pressure",
                };
                log_disconnect(&session.peer, reason, None, None);
                malicious = matches!(fault, IngressFault::OversizedControl);
                let _ = writer.send_disconnect(if malicious { 2 } else { 0x10 });
            }
            let _ = writer.close();
            let _ = self.registry.disconnect_session(&session.peer);
            self.lifecycle.push_back(HostEvent::Close {
                peer: session.peer,
                malicious,
            });
        }
    }
}

impl Drop for SocketHost {
    fn drop(&mut self) {
        self.shutdown.stop();
        for session in self.active.values() {
            session.alive.store(false, Ordering::Release);
            let _ = session.writer.close();
        }
        for pending in self.pending.drain(..) {
            let _ = pending.worker.join();
        }
        for (_, session) in self.active.drain() {
            let _ = session.worker.join();
        }
        if let Some(collector) = &self.packet_collector {
            for priority in 0..3 {
                collector.set_depth(priority, 0);
            }
        }
    }
}

struct SessionIngress {
    peer: PeerRef,
    lane: u32,
    alive: Arc<AtomicBool>,
    ready: Arc<AtomicBool>,
    fault_due: Arc<AtomicBool>,
    pong_due: Arc<AtomicBool>,
    registry: Arc<PeerRegistry>,
    deep_sync: Arc<AtomicBool>,
    pressure: Arc<Pressure>,
    processing: Arc<Processing>,
    packets: Arc<PacketQueue>,
    packet_collector: Option<Arc<PacketCollector>>,
    wake: SyncSender<()>,
}

enum IngressFault {
    PendingTraffic,
    OversizedControl,
    QueuePressure,
}

impl SessionIngress {
    fn run(self, mut reader: SessionReader) -> Option<(SessionReader, IngressFault)> {
        let fault = self.receive(&mut reader);
        if fault.is_some() {
            self.fault_due.store(true, Ordering::Release);
        } else {
            self.alive.store(false, Ordering::Release);
        }
        let _ = self.wake.try_send(());
        fault.map(|fault| (reader, fault))
    }

    fn receive(&self, reader: &mut SessionReader) -> Option<IngressFault> {
        while self.alive.load(Ordering::Acquire) {
            let message = match reader.receive() {
                Ok((message, _)) => message,
                Err(error) => {
                    if self.alive.load(Ordering::Acquire) {
                        log_disconnect(&self.peer, "receive_failed", None, Some(&error));
                    }
                    break;
                }
            };
            match message {
                Message::Packet {
                    packet_type,
                    payload,
                } => {
                    if packet_type.is_priority_marker() {
                        continue;
                    }
                    let source = PacketSource {
                        peer: self.peer.clone(),
                        capability_version: self.lane,
                        packet_type,
                        packet_id: 0,
                    };
                    let collector = self.packet_collector.as_ref();
                    let capture = collector.and_then(|collector| collector.receive(&source));
                    let reject = |capture: Option<crate::telemetry::PacketCapture>, outcome| {
                        if let Some(collector) = collector {
                            collector.outcome(&source, outcome);
                        }
                        if let Some(capture) = capture {
                            capture.reject(outcome);
                        }
                    };
                    if !self
                        .registry
                        .accepts(&self.peer, packet_type)
                        .unwrap_or(false)
                    {
                        reject(capture, PacketOutcome::ReaderSession);
                        return Some(IngressFault::PendingTraffic);
                    }
                    if self.deep_sync.load(Ordering::Acquire)
                        && !packet_type.allowed_during_deep_sync()
                    {
                        reject(capture, PacketOutcome::ReaderDeepSync);
                        continue;
                    }
                    if self
                        .pressure
                        .reject(self.lane, self.packets.len(), &self.processing)
                    {
                        reject(capture, PacketOutcome::ReaderPressure);
                        return Some(IngressFault::QueuePressure);
                    }
                    if queue::fixed_width_control(packet_type)
                        && payload.len() > queue::CONTROL_BYTES
                    {
                        reject(capture, PacketOutcome::OversizedControl);
                        return Some(IngressFault::OversizedControl);
                    }
                    if self
                        .packets
                        .push_observed(source, payload, collector.map(Arc::as_ref), capture)
                        .is_err()
                    {
                        return Some(IngressFault::QueuePressure);
                    }
                    if packet_type == PacketType::StatusPacket
                        && !self.ready.load(Ordering::Acquire)
                    {
                        let _ = self.wake.try_send(());
                        // Keep later frames on the socket until the consumer validates Status.
                        while self.alive.load(Ordering::Acquire)
                            && !self.ready.load(Ordering::Acquire)
                        {
                            thread::park_timeout(POLL_INTERVAL);
                        }
                    }
                }
                Message::Ping => self.pong_due.store(true, Ordering::Release),
                Message::Pong => continue,
                Message::Disconnect { reason } => {
                    log_disconnect(&self.peer, "remote_disconnect", Some(reason), None);
                    break;
                }
            }
            let _ = self.wake.try_send(());
        }
        None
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
