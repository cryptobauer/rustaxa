//! Collects writes at the benchmark transport boundary.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use anyhow::{Result, bail};
use rlp::Rlp;
use rustaxa_network::{host::BenchmarkWriter, packet::PacketType, peers::PeerRef};
use rustaxa_types::ethereum::NodeId;

#[cfg(test)]
mod tests;

/// Counts packet attempts that reached the memory writer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SinkCounts {
    /// Number of accepted attempts.
    pub accepted: u64,
    /// Number of failed attempts.
    pub failed: u64,
    /// Size of accepted payloads in bytes.
    pub accepted_bytes: u64,
    /// Size of failed payloads in bytes.
    pub failed_bytes: u64,
    /// Full transaction members in accepted transaction gossip payloads.
    pub transaction_members: u64,
    /// Time when the writer last accepted a packet in this group.
    pub last_accepted_at: Option<Instant>,
}

impl SinkCounts {
    fn record(&mut self, bytes: u64, members: u64, accepted_at: Option<Instant>) {
        if let Some(at) = accepted_at {
            self.accepted += 1;
            self.accepted_bytes += bytes;
            self.transaction_members += members;
            self.last_accepted_at = Some(at);
        } else {
            self.failed += 1;
            self.failed_bytes += bytes;
        }
    }
}

/// One packet accepted by the memory writer in exact capture mode.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SinkPacket {
    /// Destination session of the write.
    pub peer: PeerRef,
    /// Capability-relative packet type.
    pub kind: PacketType,
    /// Payload at the writer boundary.
    pub payload: Vec<u8>,
    /// Time when the writer accepted the packet.
    pub at: Instant,
}

/// Writes collected during one measurement window.
#[derive(Clone, Debug, Default)]
pub struct SinkSnapshot {
    /// Counts across all destinations and packet types.
    pub total: SinkCounts,
    /// Counts by capability-relative packet ID.
    pub by_kind: BTreeMap<u8, SinkCounts>,
    /// Counts by node and session ID.
    pub by_destination: BTreeMap<(NodeId, u64), SinkCounts>,
    /// Counts by exact destination and capability-relative packet ID.
    pub by_destination_kind: BTreeMap<((NodeId, u64), u8), SinkCounts>,
    /// Accepted packets in write order. Counter mode does not retain payloads.
    pub packets: Option<Vec<SinkPacket>>,
    /// Time when the writer accepted the first packet.
    pub first_accepted_at: Option<Instant>,
    /// Time when the writer accepted the last packet.
    pub last_accepted_at: Option<Instant>,
}

/// Shared memory writer for socket-free benchmarks.
#[derive(Clone)]
pub struct BenchmarkSink {
    state: Arc<Mutex<SinkState>>,
}

#[derive(Default)]
struct SinkState {
    snapshot: SinkSnapshot,
    fail_next: Option<(PeerRef, PacketType)>,
    sealed: bool,
}

impl BenchmarkSink {
    /// Starts a measurement window with optional exact packet capture.
    pub fn new(exact: bool) -> Self {
        Self {
            state: Arc::new(Mutex::new(SinkState {
                snapshot: SinkSnapshot {
                    packets: exact.then(Vec::new),
                    ..SinkSnapshot::default()
                },
                ..SinkState::default()
            })),
        }
    }

    /// Returns a writer that shares this sink's measurement window.
    pub fn writer(&self) -> BenchmarkWriter {
        let sink = self.clone();
        Box::new(move |peer, kind, payload| sink.write(peer, kind, payload))
    }

    /// Clears counts, captured packets and pending failures. Reopens the window.
    pub fn reset(&self) {
        let mut state = self.state.lock().expect("benchmark sink lock");
        let exact = state.snapshot.packets.is_some();
        *state = SinkState {
            snapshot: SinkSnapshot {
                packets: exact.then(Vec::new),
                ..SinkSnapshot::default()
            },
            ..SinkState::default()
        };
    }

    /// Returns the current counts and any captured packets.
    pub fn snapshot(&self) -> SinkSnapshot {
        self.state
            .lock()
            .expect("benchmark sink lock")
            .snapshot
            .clone()
    }

    /// Closes the measurement window. Subsequent writes succeed without collection until reset.
    pub fn seal(&self) -> SinkSnapshot {
        let mut state = self.state.lock().expect("benchmark sink lock");
        state.sealed = true;
        state.snapshot.clone()
    }

    pub(super) fn seal_in_place(&self) {
        self.state.lock().expect("benchmark sink lock").sealed = true;
    }

    /// Sets a one-shot failure for the next write to this session and packet type.
    pub fn fail_next(&self, peer: PeerRef, kind: PacketType) {
        self.state.lock().expect("benchmark sink lock").fail_next = Some((peer, kind));
    }

    fn write(&self, peer: &PeerRef, kind: PacketType, payload: &[u8]) -> Result<()> {
        let mut state = self.state.lock().expect("benchmark sink lock");
        if state.sealed {
            return Ok(());
        }
        let failed = state
            .fail_next
            .as_ref()
            .is_some_and(|(target, packet_type)| target == peer && *packet_type == kind);
        if failed {
            state.fail_next = None;
        }
        let accepted_at = (!failed).then(Instant::now);
        let snapshot = &mut state.snapshot;
        let bytes = payload.len() as u64;
        let members = if kind == PacketType::TransactionPacket && !failed {
            Rlp::new(payload)
                .at(0)
                .and_then(|list| list.item_count())
                .unwrap_or_default() as u64
        } else {
            0
        };
        let destination = (peer.node, peer.session.0);
        snapshot.total.record(bytes, members, accepted_at);
        snapshot
            .by_kind
            .entry(kind.into())
            .or_default()
            .record(bytes, members, accepted_at);
        snapshot
            .by_destination
            .entry(destination)
            .or_default()
            .record(bytes, members, accepted_at);
        snapshot
            .by_destination_kind
            .entry((destination, kind.into()))
            .or_default()
            .record(bytes, members, accepted_at);
        let Some(at) = accepted_at else {
            bail!("injected benchmark writer failure");
        };
        snapshot.first_accepted_at.get_or_insert(at);
        snapshot.last_accepted_at = Some(at);
        if let Some(packets) = &mut snapshot.packets {
            packets.push(SinkPacket {
                peer: peer.clone(),
                kind,
                payload: payload.to_vec(),
                at,
            });
        }
        Ok(())
    }
}
