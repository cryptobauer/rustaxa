//! Owned packet handles shared by ingress producers and dispatch stages.

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use bytes::Bytes;
use rustaxa_arena::arena::{Arena, BorrowError, InsertError, SlotId, TryReserveError};
use thiserror::Error;

use rustaxa_types::validator_signals::network::{QueueOutcome, queue_event};

use crate::{
    packet::PacketType,
    peers::PeerRef,
    telemetry::{PacketCapture, PacketDispatch, packet_class},
};

/// Immutable routing facts captured when a packet is received.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PacketSource {
    /// The exact transport session that sent the packet.
    pub peer: PeerRef,
    /// The negotiated tarcap capability version.
    pub capability_version: u32,
    /// The capability-relative packet type.
    pub packet_type: PacketType,
    /// The source packet ID assigned by the transport scheduler.
    pub packet_id: u64,
}

/// Fixed-slot packet store with an independent bound on retained payload bytes.
pub struct PacketStore {
    arena: Arena<Bytes>,
    byte_limit: usize,
    retained_bytes: AtomicUsize,
}

impl PacketStore {
    /// Allocates the slots. The slot count must be a nonzero power of two.
    pub fn new(slots: usize, byte_limit: usize) -> anyhow::Result<Arc<Self>> {
        Ok(Arc::new(Self {
            arena: Arena::new(slots)?,
            byte_limit,
            retained_bytes: AtomicUsize::new(0),
        }))
    }

    /// Copies lent transport bytes once, after both capacity checks pass.
    ///
    /// The returned event owns the reservation. A rejected reservation does
    /// not keep the transport buffer or consume capacity.
    pub fn store(
        self: &Arc<Self>,
        source: PacketSource,
        payload: &[u8],
    ) -> Result<NetworkEvent, StorePacketError> {
        self.store_packet(source, payload.len(), || Bytes::copy_from_slice(payload))
    }

    /// Leases capacity and transfers the socket buffer into the packet store.
    ///
    /// The caller must supply a buffer whose backing allocation is bounded by
    /// its payload size and transport framing overhead.
    pub(crate) fn store_owned(
        self: &Arc<Self>,
        source: PacketSource,
        payload: Bytes,
    ) -> Result<NetworkEvent, StorePacketError> {
        let kind = source.packet_type;
        self.store_packet(source, payload.len(), || payload)
            .inspect_err(|error| {
                let outcome = match error {
                    StorePacketError::Reserve(_) => QueueOutcome::SlotLimit,
                    StorePacketError::ByteLimit => QueueOutcome::ByteLimit,
                    StorePacketError::Insert(_) => QueueOutcome::StoreError,
                };
                queue_event(packet_class(kind), outcome);
            })
    }

    fn store_packet(
        self: &Arc<Self>,
        source: PacketSource,
        length: usize,
        payload: impl FnOnce() -> Bytes,
    ) -> Result<NetworkEvent, StorePacketError> {
        let reservation = self.arena.try_reserve()?;
        let bytes = ByteReservation::new(self.clone(), length)?;
        let slot = self.arena.insert(reservation, payload())?;
        Ok(NetworkEvent {
            source,
            slot,
            bytes,
            capture: None,
            dispatch_signal: None,
        })
    }

    /// Returns the payload bytes currently charged to the store.
    pub fn retained_bytes(&self) -> usize {
        self.retained_bytes.load(Ordering::Relaxed)
    }

    #[cfg(feature = "packet_pipeline_bench")]
    pub(crate) fn retained_slots(&self) -> usize {
        self.arena.slots_in_use()
    }
}

/// Single owner of an arena slot and its byte allowance.
///
/// Move the event to transfer responsibility. Dropping it before dispatch,
/// after dispatch, or when the queue shuts down releases the payload.
pub struct NetworkEvent {
    source: PacketSource,
    slot: SlotId,
    bytes: ByteReservation,
    pub(crate) capture: Option<Box<PacketCapture>>,
    pub(crate) dispatch_signal: Option<PacketDispatch>,
}

impl NetworkEvent {
    /// Returns receipt facts without accessing packet storage.
    pub fn source(&self) -> &PacketSource {
        &self.source
    }

    /// Assigns the scheduler ID before the event is published to a queue.
    pub fn set_packet_id(&mut self, packet_id: u64) {
        self.source.packet_id = packet_id;
    }

    /// Transfers the optional packet trace to the dispatch owner.
    pub fn take_capture(&mut self) -> Option<Box<PacketCapture>> {
        self.capture.take()
    }

    /// Transfers the scheduler measurement to the dispatch owner.
    pub fn take_dispatch_signal(&mut self) -> Option<PacketDispatch> {
        self.dispatch_signal.take()
    }

    /// Returns the encoded length captured at receipt.
    pub fn encoded_len(&self) -> usize {
        self.bytes.len
    }

    /// Checks the current source before borrowing the payload for dispatch.
    ///
    /// A rejected source returns `Ok(None)`. A dispatch result or arena error
    /// is returned to the caller. The payload borrow cannot leave the callback.
    /// The slot is retired on every return path.
    pub fn dispatch<T>(
        self,
        is_allowed: impl FnOnce(&PacketSource) -> bool,
        consume: impl FnOnce(&PacketSource, &[u8]) -> T,
    ) -> Result<Option<T>, BorrowError> {
        if !is_allowed(&self.source) {
            return Ok(None);
        }

        let payload = self.bytes.store.arena.borrow(self.slot)?;
        Ok(Some(consume(&self.source, &payload)))
    }
}

impl Drop for NetworkEvent {
    fn drop(&mut self) {
        if let Err(error) = self.bytes.store.arena.retire(self.slot) {
            debug_assert!(false, "failed to retire owned packet slot: {error}");
        }
    }
}

struct ByteReservation {
    store: Arc<PacketStore>,
    len: usize,
}

impl ByteReservation {
    fn new(store: Arc<PacketStore>, len: usize) -> Result<Self, StorePacketError> {
        store
            .retained_bytes
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |retained| {
                retained
                    .checked_add(len)
                    .filter(|sum| *sum <= store.byte_limit)
            })
            .map_err(|_| StorePacketError::ByteLimit)?;
        Ok(Self { store, len })
    }
}

impl Drop for ByteReservation {
    fn drop(&mut self) {
        self.store
            .retained_bytes
            .fetch_sub(self.len, Ordering::Relaxed);
    }
}

/// Capacity or storage error before a packet is accepted.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum StorePacketError {
    /// The retained byte allowance cannot fit this payload.
    #[error("packet store byte limit reached")]
    ByteLimit,
    /// The bounded slot scan could not reserve a slot on this attempt.
    #[error(transparent)]
    Reserve(#[from] TryReserveError),
    /// The reserved slot could not be filled.
    #[error(transparent)]
    Insert(#[from] InsertError),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::peers::SessionId;
    use rustaxa_types::ethereum::NodeId;

    #[cfg(target_os = "linux")]
    mod benchmark;

    fn source() -> PacketSource {
        PacketSource {
            peer: PeerRef::new(NodeId::new([1; 64]), SessionId(1)),
            capability_version: 5,
            packet_type: PacketType::TransactionPacket,
            packet_id: 4,
        }
    }

    #[test]
    fn dispatch_preserves_receipt_facts_and_bytes_and_releases_slot() {
        let store = PacketStore::new(1, 4).unwrap();
        let event = store.store(source(), b"data").unwrap();
        assert_eq!(event.encoded_len(), 4);
        let result = event
            .dispatch(
                |facts| facts == &source(),
                |facts, bytes| {
                    assert_eq!(facts, &source());
                    assert_eq!(bytes, b"data");
                    "domain result"
                },
            )
            .unwrap();
        assert_eq!(result, Some("domain result"));
        assert_eq!(store.retained_bytes(), 0);
        assert!(store.store(source(), b"next").is_ok());
    }

    #[test]
    fn rejection_does_not_borrow_a_slot() {
        let store = PacketStore::new(1, 4).unwrap();
        let event = store.store(source(), b"data").unwrap();
        let guard = store.arena.borrow(event.slot).unwrap();
        // Drop the concurrent reader inside the source check. Returning false
        // must release the event without calling the consumer.
        assert_eq!(
            event.dispatch(
                |_| {
                    drop(guard);
                    false
                },
                |_, _| panic!("rejected packet reached consumer")
            ),
            Ok(None)
        );
        assert_eq!(store.retained_bytes(), 0);
    }

    #[test]
    fn byte_pressure_does_not_consume_the_remaining_slots() {
        let store = PacketStore::new(2, 4).unwrap();
        let first = store.store(source(), b"123").unwrap();
        assert!(matches!(
            store.store(source(), b"45"),
            Err(StorePacketError::ByteLimit)
        ));
        let second = store.store(source(), b"4").unwrap();
        assert_eq!(store.retained_bytes(), 4);
        drop((first, second));
        assert_eq!(store.retained_bytes(), 0);
    }

    #[test]
    fn panic_during_dispatch_releases_payload_and_capacity() {
        let store = PacketStore::new(1, 4).unwrap();
        let event = store.store(source(), b"data").unwrap();
        let result = std::panic::catch_unwind(|| {
            let _ = event.dispatch(|_| true, |_, _| panic!("consumer panic"));
        });
        assert!(result.is_err());
        assert_eq!(store.retained_bytes(), 0);
        let next = store.store(source(), b"next").unwrap();
        assert_eq!(next.dispatch(|_| true, |_, bytes| bytes.len()), Ok(Some(4)));
    }
}
