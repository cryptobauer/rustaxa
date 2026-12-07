//! Connects decoded benchmark producers and an in-memory writer to the native host.

use std::{net::Ipv4Addr, sync::Weak};

use bytes::Bytes;

use crate::{
    telemetry::PacketOutcome,
    transport::{CAPABILITY_OFFSET, TarcapVersion, validate_outbound_packet},
};

use super::ingress::IngressAdmission;

use super::*;

/// Ordered in-memory writer for one packet addressed to an exact live session.
pub type BenchmarkWriter = Box<dyn FnMut(&PeerRef, PacketType, &[u8]) -> Result<()> + Send>;

/// Result of offering one decoded packet to the native reader gates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BenchmarkAdmission {
    /// The native queue owns the packet.
    Queued,
    /// The packet is a priority marker.
    Ignored,
    /// A reader or queue gate rejected the packet.
    Rejected(PacketOutcome),
}

/// Producer for packets from one benchmark peer session.
#[derive(Clone)]
pub struct BenchmarkIngress {
    peer: PeerRef,
    session: Weak<BenchmarkSession>,
}

impl BenchmarkIngress {
    /// Returns the peer and exact session assigned by the host registry.
    pub fn peer(&self) -> &PeerRef {
        &self.peer
    }

    /// Offers owned bytes from the decoded packet boundary.
    ///
    /// The caller supplies a checked RLP envelope within the transport size
    /// limit. The backing allocation must be bounded by the payload size and
    /// transport framing overhead. Wait for admission of the initial Status
    /// before offering the next packet.
    pub fn submit(&self, kind: PacketType, payload: Bytes) -> BenchmarkAdmission {
        let Some(session) = self.session.upgrade() else {
            return BenchmarkAdmission::Rejected(PacketOutcome::ReaderSession);
        };
        let mut state = session.state.lock().expect("benchmark ingress lock");
        if session.stopped() {
            return BenchmarkAdmission::Rejected(PacketOutcome::ReaderSession);
        }
        if state.initial_status_queued {
            if !session.ingress.ready.load(Ordering::Acquire) {
                return BenchmarkAdmission::Rejected(PacketOutcome::ReaderSession);
            }
            state.initial_status_queued = false;
        }
        if matches!(kind, PacketType::Unknown | PacketType::PacketCount) {
            return BenchmarkAdmission::Rejected(PacketOutcome::Unsupported);
        }
        match session.ingress.admit(kind, payload) {
            IngressAdmission::Queued => {
                if kind == PacketType::StatusPacket
                    && !session.ingress.ready.load(Ordering::Acquire)
                {
                    state.initial_status_queued = true;
                }
                let _ = session.ingress.wake.try_send(());
                BenchmarkAdmission::Queued
            }
            IngressAdmission::Ignored => BenchmarkAdmission::Ignored,
            IngressAdmission::Rejected {
                outcome,
                fault: close,
            } => {
                if close.is_some() {
                    state.fault = close;
                    session.ingress.fault_due.store(true, Ordering::Release);
                    let _ = session.ingress.wake.try_send(());
                }
                BenchmarkAdmission::Rejected(outcome)
            }
        }
    }
}

pub(super) struct BenchmarkSession {
    ingress: SessionIngress,
    shutdown: SocketShutdown,
    // Prevents an in-flight submit from publishing a packet after close or drop.
    state: Mutex<BenchmarkState>,
}

#[derive(Default)]
struct BenchmarkState {
    initial_status_queued: bool,
    fault: Option<IngressFault>,
}

impl BenchmarkSession {
    pub(super) fn stopped(&self) -> bool {
        self.shutdown.is_stopped()
            || !self.ingress.alive.load(Ordering::Acquire)
            || self.ingress.fault_due.load(Ordering::Acquire)
    }

    pub(super) fn stop(&self) -> bool {
        let state = self.state.lock().expect("benchmark ingress lock");
        self.ingress.alive.store(false, Ordering::Release);
        matches!(state.fault, Some(IngressFault::OversizedControl))
    }

    pub(super) fn send(
        &self,
        writer: &mut BenchmarkWriter,
        kind: PacketType,
        payload: &[u8],
    ) -> (Option<PacketWriteOutcome>, Result<()>) {
        if let Err(error) = validate_outbound_packet(kind, payload) {
            return (Some(PacketWriteOutcome::Rejected), Err(error));
        }
        match writer(&self.ingress.peer, kind, payload) {
            Ok(()) => (Some(PacketWriteOutcome::MemoryAccepted), Ok(())),
            Err(error) => {
                self.stop();
                (Some(PacketWriteOutcome::MemoryFailed), Err(error))
            }
        }
    }
}

impl SocketHost {
    /// Creates a native packet host with no listener, dials, or socket workers.
    pub fn bind_benchmark(max_peers: usize, writer: BenchmarkWriter) -> Result<Self> {
        ensure!(max_peers > 0, "network host needs at least one peer slot");
        Self::with_io(
            HostIo::Benchmark(writer),
            SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)),
            max_peers,
        )
    }

    /// Returns whether the host uses the in-memory writer.
    pub fn is_benchmark(&self) -> bool {
        matches!(self.io, HostIo::Benchmark(_))
    }

    /// Opens one v6 session. Its first status follows the native admission path.
    pub fn add_benchmark_peer(&mut self, node: NodeId) -> Result<BenchmarkIngress> {
        ensure!(self.is_benchmark(), "network host uses sockets");
        ensure!(!self.shutdown.is_stopped(), "benchmark host stopped");
        self.reap_sessions();
        ensure!(
            self.active.len() < self.max_peers,
            "benchmark host has no free peer slot"
        );
        let version = TarcapVersion::V6;
        let lane = version.into();
        ensure!(
            self.pressure.may_open(lane, self.packets.len()),
            "benchmark host refused peer under queue pressure"
        );
        let peer = self.registry.connect_socket(node)?;
        let session = Arc::new(BenchmarkSession {
            ingress: self.session_ingress(peer.clone(), lane),
            shutdown: self.shutdown.clone(),
            state: Mutex::new(BenchmarkState::default()),
        });
        self.active.insert(
            node,
            Active {
                peer: peer.clone(),
                ready: session.ingress.ready.clone(),
                lane,
                alive: session.ingress.alive.clone(),
                fault_due: session.ingress.fault_due.clone(),
                processing: session.ingress.processing.clone(),
                io: ActiveIo::Benchmark(session.clone()),
            },
        );
        self.lifecycle.push_back(HostEvent::Open(
            peer.clone(),
            SessionInfo {
                peer: node,
                version,
                capability_offset: CAPABILITY_OFFSET,
                peer_wire_version: 1029,
                peer_supports_period_dag_repair: true,
                remote_addr: SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
            },
        ));
        let _ = self.wake.try_send(());
        Ok(BenchmarkIngress {
            peer,
            session: Arc::downgrade(&session),
        })
    }

    /// Returns bytes charged to queued packets and leases already dequeued.
    pub fn benchmark_retained_bytes(&self) -> usize {
        self.packets.retained_bytes()
    }

    /// Counts occupied slots and pending reservations.
    ///
    /// Call after producers stop and the scheduler reaches the drain barrier
    /// to obtain an exact count.
    pub fn benchmark_retained_slots(&self) -> usize {
        self.packets.retained_slots()
    }
}

#[cfg(test)]
mod tests;
