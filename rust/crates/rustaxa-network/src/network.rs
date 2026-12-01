//! Bounded packet queue for Rust transport producers.

use std::sync::Arc;

use rtrb::{Producer, RingBuffer};
use rustaxa_types::ethereum::NodeId;
use thiserror::Error;

use crate::{
    events::{NetworkEvent, PacketSource, PacketStore, StorePacketError},
    ingress::Ingress,
    peers::{PeerRef, PeerRegistry, PeerRegistryError},
};

/// Single-producer ingress queue. Each queued event owns its packet until
/// dispatch, rejection, or destruction of the queue.
pub struct Network {
    store: Arc<PacketStore>,
    producer: Producer<NetworkEvent>,
    ingress: Ingress,
    registry: Arc<PeerRegistry>,
}

impl Network {
    /// Creates an ingress queue with a nonzero event capacity.
    pub fn new(store: Arc<PacketStore>, queue_size: usize) -> Self {
        assert!(queue_size > 0, "packet queue must have positive capacity");
        let (producer, consumer) = RingBuffer::new(queue_size);
        let registry = Arc::new(PeerRegistry::new());
        let ingress = Ingress::new(consumer, registry.clone());
        Self {
            store,
            producer,
            ingress,
            registry,
        }
    }

    /// Returns the active peer registry used by the dispatch stage.
    pub fn peers(&self) -> &PeerRegistry {
        &self.registry
    }

    /// Registers a pending session if the ingress queue can accept more work.
    pub fn connect(&self, node: NodeId) -> Result<PeerRef, PeerHandlingError> {
        if self.producer.is_full() {
            return Err(PeerHandlingError::QueueFull);
        }
        Ok(self.registry.connect(node)?)
    }

    /// Stores the encoded packet and transfers ownership to the queue.
    ///
    /// A full queue releases the slot and byte reservation.
    pub fn ingest(
        &mut self,
        source: PacketSource,
        payload: &[u8],
    ) -> Result<(), IngestPacketError> {
        let event = self.store.store(source, payload)?;
        self.producer
            .push(event)
            .map_err(|_| IngestPacketError::QueueFull)?;
        self.ingress.wake();
        Ok(())
    }

    /// Starts the worker once. It dispatches current sessions to `consume`.
    /// Dropping the network stops the worker and releases all queued packets.
    pub fn start(&mut self, consume: impl FnMut(&PacketSource, &[u8]) + Send + 'static) {
        self.ingress.start(consume);
    }
}

/// Failure to retain or queue an encoded packet.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum IngestPacketError {
    /// The packet could not be retained.
    #[error(transparent)]
    Store(#[from] StorePacketError),
    /// The event queue is full.
    #[error("packet queue is full")]
    QueueFull,
}

/// Failure to accept a pending session.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum PeerHandlingError {
    /// The registry could not open the session.
    #[error(transparent)]
    Registry(#[from] PeerRegistryError),
    /// The event queue is full.
    #[error("packet queue is full")]
    QueueFull,
}

#[cfg(test)]
mod tests {
    use crate::packet::PacketType;
    use std::{sync::mpsc, time::Duration};

    use super::*;

    fn source(peer: &PeerRef, packet_type: PacketType, packet_id: u64) -> PacketSource {
        PacketSource {
            peer: peer.clone(),
            capability_version: 5,
            packet_type,
            packet_id,
        }
    }

    #[test]
    fn failed_enqueue_and_shutdown_release_owned_bytes() {
        let store = PacketStore::new(2, 20).unwrap();
        let mut network = Network::new(store.clone(), 1);
        let peer = network.connect(NodeId::new([1; 64])).unwrap();
        let packet = source(&peer, PacketType::StatusPacket, 0);
        network.ingest(packet.clone(), b"queued").unwrap();
        assert_eq!(
            network.ingest(packet, b"rejected"),
            Err(IngestPacketError::QueueFull)
        );
        assert_eq!(store.retained_bytes(), 6);
        drop(network);
        assert_eq!(store.retained_bytes(), 0);
    }

    #[test]
    fn replacement_gets_pending_status_and_its_own_ready_packet_only() {
        let store = PacketStore::new(8, 64).unwrap();
        let mut network = Network::new(store.clone(), 8);
        let node = NodeId::new([1; 64]);
        let first = network.connect(node).unwrap();
        network.peers().mark_ready(&first).unwrap();
        network
            .ingest(source(&first, PacketType::TransactionPacket, 0), b"old")
            .unwrap();
        network.peers().disconnect(node).unwrap();

        let replacement = network.connect(node).unwrap();
        assert_ne!(first, replacement);
        assert!(network.peers().mark_malicious(&first).is_err());
        network
            .ingest(
                source(&replacement, PacketType::TransactionPacket, 1),
                b"pending",
            )
            .unwrap();
        network
            .ingest(
                source(&replacement, PacketType::StatusPacket, 2),
                b"initial",
            )
            .unwrap();

        let (sent, received) = mpsc::channel();
        network.start(move |facts, payload| {
            sent.send((facts.packet_id, payload.to_vec())).unwrap();
        });
        assert_eq!(
            received.recv_timeout(Duration::from_secs(2)).unwrap(),
            (2, b"initial".to_vec())
        );
        network.peers().mark_ready(&replacement).unwrap();
        network
            .ingest(
                source(&replacement, PacketType::TransactionPacket, 3),
                b"ready",
            )
            .unwrap();
        assert_eq!(
            received.recv_timeout(Duration::from_secs(2)).unwrap(),
            (3, b"ready".to_vec())
        );
        drop(network);
        assert_eq!(store.retained_bytes(), 0);
    }

    #[test]
    fn malicious_session_is_rejected_at_dispatch() {
        let store = PacketStore::new(2, 32).unwrap();
        let mut network = Network::new(store.clone(), 2);
        let first = network.connect(NodeId::new([1; 64])).unwrap();
        let second = network.connect(NodeId::new([2; 64])).unwrap();
        network.peers().mark_ready(&first).unwrap();
        network
            .ingest(source(&first, PacketType::TransactionPacket, 0), b"discard")
            .unwrap();
        network.peers().mark_malicious(&first).unwrap();
        network
            .ingest(source(&second, PacketType::StatusPacket, 1), b"initial")
            .unwrap();

        let (sent, received) = mpsc::channel();
        network.start(move |facts, _| sent.send(facts.packet_id).unwrap());
        assert_eq!(received.recv_timeout(Duration::from_secs(2)).unwrap(), 1);
        drop(network);
        assert_eq!(store.retained_bytes(), 0);
    }
}
