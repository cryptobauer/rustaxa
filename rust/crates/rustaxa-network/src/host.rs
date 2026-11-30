//! Accepts authenticated sockets and schedules owned packets for one native consumer.

mod pressure;
mod queue;
mod shutdown;
#[cfg(test)]
mod tests;

use std::{
    collections::{HashMap, VecDeque},
    io::ErrorKind,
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
    transport::{Message, Session, SessionConfig, SessionInfo, SessionReader, SessionWriter},
};

pub use self::pressure::PressureConfig;
use self::pressure::{Pressure, Processing};
use self::queue::PacketQueue;
use self::shutdown::PendingSocket;
pub use self::shutdown::SocketShutdown;

const POLL_INTERVAL: Duration = Duration::from_millis(10);

/// Configuration for the bounded TCP host, including its authenticated identity.
pub struct HostConfig {
    /// Local TCP address. Port zero requests an available port.
    pub listen: SocketAddr,
    /// Static RLPx secret key.
    pub secret: [u8; 32],
    /// Maximum number of authenticated and handshaking sockets.
    pub max_peers: usize,
}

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
    worker: JoinHandle<Result<Session>>,
}

struct Active {
    peer: PeerRef,
    writer: SessionWriter,
    worker: JoinHandle<Option<(SessionReader, IngressFault)>>,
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
    max_peers: usize,
    registry: Arc<PeerRegistry>,
    deep_sync: Arc<AtomicBool>,
    packets: Arc<PacketQueue>,
    pending: Vec<Pending>,
    active: HashMap<NodeId, Active>,
    lifecycle: VecDeque<HostEvent>,
    wake: SyncSender<()>,
    wakeups: Receiver<()>,
    shutdown: SocketShutdown,
    pressure: Arc<Pressure>,
}

impl SocketHost {
    /// Binds before returning. Invalid key, limits, or address fail before starting workers.
    pub fn bind(config: HostConfig) -> Result<Self> {
        ensure!(
            config.max_peers > 0,
            "network host needs at least one peer slot"
        );
        let secret = SecretKey::from_byte_array(&config.secret).context("invalid RLPx secret")?;
        let listener = TcpListener::bind(config.listen).context("bind RLPx listener")?;
        listener.set_nonblocking(true)?;
        let address = listener.local_addr()?;
        let (wake, wakeups) = sync_channel(1);
        Ok(Self {
            listener,
            address,
            secret,
            max_peers: config.max_peers,
            registry: Arc::new(PeerRegistry::new()),
            deep_sync: Arc::new(AtomicBool::new(false)),
            packets: Arc::new(PacketQueue::new()?),
            pending: Vec::new(),
            active: HashMap::new(),
            lifecycle: VecDeque::new(),
            wake,
            wakeups,
            shutdown: SocketShutdown::default(),
            pressure: Arc::new(Pressure::new(PressureConfig::default())),
        })
    }

    /// Returns the bound TCP address, including the selected port.
    pub fn address(&self) -> SocketAddr {
        self.address
    }

    /// Gives the application a stop signal that does not need the scheduler lock.
    pub fn shutdown_handle(&self) -> SocketShutdown {
        self.shutdown.clone()
    }

    /// Sets overload handling before the host starts accepting sockets.
    pub fn configure_pressure(&mut self, config: PressureConfig) {
        assert!(self.active.is_empty() && self.pending.is_empty());
        self.pressure = Arc::new(Pressure::new(config));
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
        if let Some(packet) = self.packets.pop(|source| {
            !self.accepts(source)
                || (can_dispatch(source.packet_type)
                    && (allow_proposals
                        || source.packet_type != PacketType::PbftBlocksBundlePacket))
        }) {
            return Ok(Some(HostEvent::Packet(packet)));
        }
        Ok(None)
    }

    /// Sends a base-protocol health check to each active connection.
    pub fn ping_all(&mut self) {
        for session in self.active.values_mut() {
            if session.alive.load(Ordering::Acquire) && session.writer.send_ping().is_err() {
                session.alive.store(false, Ordering::Release);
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
            || peer == crate::transport::node_id(&self.secret)
        {
            return Ok(false);
        }
        self.start_handshake(None, Some((peer, address)))?;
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
        Ok(self.registry.mark_ready(peer)?)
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
        ensure!(self.is_live(peer), "network send target session expired");
        self.active
            .get_mut(&peer.node)
            .expect("live session")
            .writer
            .send_packet(kind, payload)?;
        Ok(())
    }

    /// Sends a disconnect to the exact connection and cancels its reader.
    pub fn disconnect(&mut self, peer: &PeerRef, reason: u8) {
        if self.is_live(peer) {
            let session = self.active.get_mut(&peer.node).expect("live session");
            session.alive.store(false, Ordering::Release);
            let _ = session.writer.send_disconnect(reason);
            let _ = session.writer.close();
        }
    }

    fn accept_connections(&mut self) -> Result<()> {
        while self.active.len() + self.pending.len() < self.max_peers {
            let (socket, _) = match self.listener.accept() {
                Ok(connection) => connection,
                Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                Err(error) => return Err(error).context("accept RLPx socket"),
            };
            self.start_handshake(Some(socket), None)?;
        }
        Ok(())
    }

    fn start_handshake(
        &mut self,
        accepted: Option<TcpStream>,
        target: Option<(NodeId, SocketAddr)>,
    ) -> Result<()> {
        let cancel = Arc::new(Mutex::new(PendingSocket {
            stopped: false,
            socket: accepted.as_ref().map(TcpStream::try_clone).transpose()?,
        }));
        self.shutdown.register(&cancel)?;
        let pending_io = cancel.clone();
        let secret = self.secret;
        let port = self.address.port();
        let wake = self.wake.clone();
        let worker = thread::Builder::new()
            .name("rlpx-handshake".into())
            .spawn(move || {
                let config = SessionConfig {
                    listen_port: port,
                    ..SessionConfig::default()
                };
                let result = match target {
                    Some((peer, address)) => (|| {
                        let socket = TcpStream::connect_timeout(&address, Duration::from_secs(2))?;
                        {
                            let mut pending =
                                pending_io.lock().expect("handshake cancellation lock");
                            ensure!(!pending.stopped, "host stopped during TCP dial");
                            pending.socket = Some(socket.try_clone()?);
                        }
                        Session::connect(socket, secret, peer, &config)
                    })(),
                    None => {
                        Session::accept(accepted.expect("accepted TCP stream"), secret, &config)
                    }
                };
                let _ = wake.try_send(());
                result
            })?;
        self.pending.push(Pending {
            cancel,
            target: target.map(|(peer, _)| peer),
            worker,
        });
        Ok(())
    }

    fn start_sessions(&mut self) {
        let mut index = 0;
        while index < self.pending.len() {
            if !self.pending[index].worker.is_finished() {
                index += 1;
                continue;
            }
            let pending = self.pending.swap_remove(index);
            if let Ok(Ok(session)) = pending.worker.join() {
                self.start_session(session, pending.cancel);
            }
        }
    }

    fn start_session(&mut self, session: Session, cancellation: Arc<Mutex<PendingSocket>>) {
        let (info, reader, mut writer) = session.into_parts();
        if !self
            .pressure
            .may_open(info.version.into(), self.packets.len())
        {
            let _ = writer.send_disconnect(0x10);
            return;
        }
        let Ok(peer) = self.registry.connect(info.peer) else {
            return;
        };
        let alive = Arc::new(AtomicBool::new(true));
        let fault_due = Arc::new(AtomicBool::new(false));
        let pong_due = Arc::new(AtomicBool::new(false));
        let processing = Arc::new(Processing::default());
        let receive = SessionIngress {
            peer: peer.clone(),
            lane: info.version.into(),
            alive: alive.clone(),
            fault_due: fault_due.clone(),
            pong_due: pong_due.clone(),
            registry: self.registry.clone(),
            deep_sync: self.deep_sync.clone(),
            pressure: self.pressure.clone(),
            processing: processing.clone(),
            packets: self.packets.clone(),
            wake: self.wake.clone(),
        };
        match thread::Builder::new()
            .name("rlpx-reader".into())
            .spawn(move || receive.run(reader))
        {
            Ok(worker) => {
                self.active.insert(
                    peer.node,
                    Active {
                        peer: peer.clone(),
                        writer,
                        worker,
                        alive,
                        fault_due,
                        pong_due,
                        processing,
                        _cancellation: cancellation,
                    },
                );
                self.lifecycle.push_back(HostEvent::Open(peer, info));
            }
            Err(_) => {
                let _ = self.registry.disconnect_session(&peer);
            }
        }
    }

    fn reap_sessions(&mut self) {
        for (_, session) in self.active.extract_if(|_, session| {
            if session.pong_due.swap(false, Ordering::AcqRel)
                && session.alive.load(Ordering::Acquire)
                && session.writer.send_pong().is_err()
            {
                session.alive.store(false, Ordering::Release);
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
    }
}

struct SessionIngress {
    peer: PeerRef,
    lane: u32,
    alive: Arc<AtomicBool>,
    fault_due: Arc<AtomicBool>,
    pong_due: Arc<AtomicBool>,
    registry: Arc<PeerRegistry>,
    deep_sync: Arc<AtomicBool>,
    pressure: Arc<Pressure>,
    processing: Arc<Processing>,
    packets: Arc<PacketQueue>,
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
            let Ok((message, _)) = reader.receive() else {
                break;
            };
            match message {
                Message::Packet {
                    packet_type,
                    payload,
                } => {
                    if packet_type.is_priority_marker() {
                        continue;
                    }
                    if !self
                        .registry
                        .accepts(&self.peer, packet_type)
                        .unwrap_or(false)
                    {
                        return Some(IngressFault::PendingTraffic);
                    }
                    if self.deep_sync.load(Ordering::Acquire)
                        && !packet_type.allowed_during_deep_sync()
                    {
                        continue;
                    }
                    if self
                        .pressure
                        .reject(self.lane, self.packets.len(), &self.processing)
                    {
                        return Some(IngressFault::QueuePressure);
                    }
                    if queue::fixed_width_control(packet_type)
                        && payload.len() > queue::CONTROL_BYTES
                    {
                        return Some(IngressFault::OversizedControl);
                    }
                    let source = PacketSource {
                        peer: self.peer.clone(),
                        capability_version: self.lane,
                        packet_type,
                        packet_id: 0,
                    };
                    if self.packets.push(source, payload).is_err() {
                        return Some(IngressFault::QueuePressure);
                    }
                }
                Message::Ping => self.pong_due.store(true, Ordering::Release),
                Message::Pong => continue,
                Message::Disconnect { .. } => break,
            }
            let _ = self.wake.try_send(());
        }
        None
    }
}
