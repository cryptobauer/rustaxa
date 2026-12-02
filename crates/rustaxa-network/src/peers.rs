//! Peer registry and session state for network ingress.
//!
//! The registry keeps long-lived peer records separate from active sessions.
//! A peer may be known to the node without being connected, while an active
//! session represents one currently accepted connection for that peer. The
//! network facade uses [`PeerRef`](crate::peers::PeerRef) values to attach both peer identity and
//! session identity to packets as they enter the ingress queue.

use crate::packet::PacketType;
use rustaxa_types::ethereum::NodeId;
use std::{
    collections::{HashMap, hash_map::Entry},
    sync::{
        Arc, RwLock,
        atomic::{AtomicU64, Ordering},
    },
};
use thiserror::Error;

/// Registry of known peers and currently connected peer sessions.
pub struct PeerRegistry {
    registry: RwLock<HashMap<NodeId, Arc<PeerRecord>>>,
    connected: RwLock<HashMap<NodeId, Arc<PeerSession>>>,
    next_session: AtomicU64,
}

impl Default for PeerRegistry {
    /// Creates an empty peer registry.
    fn default() -> Self {
        Self::new()
    }
}

impl PeerRegistry {
    /// Creates an empty registry with no known or connected peers.
    pub fn new() -> Self {
        Self {
            registry: RwLock::new(HashMap::new()),
            connected: RwLock::new(HashMap::new()),
            next_session: AtomicU64::new(1),
        }
    }

    /// Creates or activates a session for `node`.
    ///
    /// The peer record is created on first contact and reused by later
    /// sessions. Only one active session is allowed for a node at a time.
    pub fn connect(&self, node: NodeId) -> Result<PeerRef, PeerRegistryError> {
        self.connect_record(self.get_or_register(node)?)
    }

    /// Opens a socket-host session. Its record expires with the connection.
    /// The application owns any peer history that must survive a reconnect.
    pub(crate) fn connect_socket(&self, node: NodeId) -> Result<PeerRef, PeerRegistryError> {
        self.connect_record(Arc::new(PeerRecord::new(node)))
    }

    fn connect_record(&self, record: Arc<PeerRecord>) -> Result<PeerRef, PeerRegistryError> {
        let node = record.node;
        match self
            .connected
            .write()
            .map_err(|_| PeerRegistryError::PoisonedLock)?
            .entry(node)
        {
            Entry::Occupied(_) => Err(PeerRegistryError::PeerAlreadyConnected { peer: node }),
            Entry::Vacant(entry) => {
                if record.malicious {
                    return Err(PeerRegistryError::MaliciousPeer { peer: node });
                }

                let session = PeerSession {
                    id: SessionId(
                        self.next_session
                            .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| {
                                id.checked_add(1)
                            })
                            .map_err(|_| PeerRegistryError::SessionIdsExhausted)?,
                    ),
                    node,
                    pending: true,
                    malicious: false,
                    record,
                };

                let v = entry.insert(Arc::new(session));

                Ok(PeerRef {
                    node,
                    session: v.id,
                })
            }
        }
    }

    /// Returns the existing peer record or creates a clean record for `node`.
    fn get_or_register(&self, node: NodeId) -> Result<Arc<PeerRecord>, PeerRegistryError> {
        Ok(self
            .registry
            .write()
            .map_err(|_| PeerRegistryError::PoisonedLock)?
            .entry(node)
            .or_insert_with(|| Arc::new(PeerRecord::new(node)))
            .clone())
    }

    /// Removes the active session for `node`.
    pub fn disconnect(&self, node: NodeId) -> Result<Option<Arc<PeerSession>>, PeerRegistryError> {
        match self
            .connected
            .write()
            .map_err(|_| PeerRegistryError::PoisonedLock)?
            .remove(&node)
        {
            Some(v) => Ok(Some(v)),
            None => Err(PeerRegistryError::DisconnectedPeer { peer: node }),
        }
    }

    /// Removes only the named connection. A delayed close cannot remove its replacement.
    pub(crate) fn disconnect_session(&self, source: &PeerRef) -> Result<bool, PeerRegistryError> {
        let mut connected = self
            .connected
            .write()
            .map_err(|_| PeerRegistryError::PoisonedLock)?;
        let Entry::Occupied(entry) = connected.entry(source.node) else {
            return Ok(false);
        };
        if entry.get().id != source.session {
            return Ok(false);
        }
        entry.remove();
        Ok(true)
    }

    /// Returns the active session reference for `node`, if the peer is connected.
    pub fn connected(&self, node: NodeId) -> Result<Option<PeerRef>, PeerRegistryError> {
        Ok(self
            .connected
            .read()
            .map_err(|_| PeerRegistryError::PoisonedLock)?
            .get(&node)
            .map(|v| PeerRef {
                node,
                session: v.id,
            }))
    }

    /// Checks current session identity and readiness without opening a packet.
    ///
    /// Pending sessions can send status. Missing, replaced, and malicious
    /// sessions cannot dispatch queued work.
    pub fn accepts(
        &self,
        source: &PeerRef,
        packet_type: PacketType,
    ) -> Result<bool, PeerRegistryError> {
        let connected = self
            .connected
            .read()
            .map_err(|_| PeerRegistryError::PoisonedLock)?;
        Ok(connected.get(&source.node).is_some_and(|session| {
            session.id == source.session
                && !session.malicious
                && (!session.pending || packet_type == PacketType::StatusPacket)
        }))
    }

    /// Promotes exactly the session that completed initial status validation.
    pub fn mark_ready(&self, source: &PeerRef) -> Result<(), PeerRegistryError> {
        self.update_session(source, |session| session.pending = false)
    }

    /// Rejects further dispatch from the matching active session.
    pub fn mark_malicious(&self, source: &PeerRef) -> Result<(), PeerRegistryError> {
        self.update_session(source, |session| session.malicious = true)
    }

    fn update_session(
        &self,
        source: &PeerRef,
        update: impl FnOnce(&mut PeerSession),
    ) -> Result<(), PeerRegistryError> {
        let mut connected = self
            .connected
            .write()
            .map_err(|_| PeerRegistryError::PoisonedLock)?;
        let session = connected
            .get_mut(&source.node)
            .ok_or(PeerRegistryError::DisconnectedPeer { peer: source.node })?;
        if session.id != source.session {
            return Err(PeerRegistryError::SessionMismatch {
                want: source.clone(),
                current_session: session.id,
            });
        }
        update(Arc::make_mut(session));
        Ok(())
    }

    /// Returns the persistent record for a known peer.
    pub fn record(&self, node: NodeId) -> Result<Arc<PeerRecord>, PeerRegistryError> {
        match self
            .registry
            .read()
            .map_err(|_| PeerRegistryError::PoisonedLock)?
            .get(&node)
        {
            Some(v) => Ok(v.clone()),
            None => Err(PeerRegistryError::UnknownPeer { peer: node }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
/// Reference to one peer session.
pub struct PeerRef {
    /// Remote node identity.
    pub node: NodeId,
    /// Connection generation for this peer reference.
    pub session: SessionId,
}

impl PeerRef {
    /// Creates a peer/session reference for packet attribution.
    pub fn new(node: NodeId, session: SessionId) -> Self {
        Self { node, session }
    }
}

/// State associated with one active connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerSession {
    /// Unique id for this active peer session.
    pub id: SessionId,

    /// Remote node identity.
    pub node: NodeId,

    /// Whether the connection is still waiting for full handshake acceptance.
    pub pending: bool,

    /// Whether this active session has been classified as malicious.
    pub malicious: bool,

    /// Persistent peer record shared with other sessions over time.
    pub record: Arc<PeerRecord>,
}

/// Long-lived peer state retained across connections.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerRecord {
    /// Remote node identity.
    pub node: NodeId,

    /// Whether this peer is barred from connecting.
    pub malicious: bool,

    /// Number of recorded protocol or behavior violations.
    pub strikes: u32,
}

impl PeerRecord {
    fn new(node: NodeId) -> Self {
        Self {
            node,
            malicious: false,
            strikes: 0,
        }
    }
}

#[derive(Error, Debug, Clone, PartialEq, Eq)]
/// Errors returned by peer registry operations.
pub enum PeerRegistryError {
    #[error("attempt to connect already connected peer {peer:?}")]
    /// The peer already has an active session.
    PeerAlreadyConnected {
        /// Node id for the peer that is already connected.
        peer: NodeId,
    },

    #[error("attempt operation on disconnected peer {peer:?}")]
    /// The operation requires an active session, but the peer is disconnected.
    DisconnectedPeer {
        /// Node id for the disconnected peer.
        peer: NodeId,
    },

    #[error("unknown peer {peer:?}")]
    /// The peer has no persistent record.
    UnknownPeer {
        /// Node id for the unknown peer.
        peer: NodeId,
    },

    #[error("malicious peer {peer:?}")]
    /// The peer is known but marked malicious.
    MaliciousPeer {
        /// Node id for the malicious peer.
        peer: NodeId,
    },

    #[error("session mismatch want {want:?}, but current session {current_session:?} ")]
    /// A packet or operation referenced a stale peer session.
    SessionMismatch {
        /// Peer/session reference supplied by the caller.
        want: PeerRef,

        /// Current active session id for the peer.
        current_session: SessionId,
    },

    /// The registry cannot issue another unique session ID.
    #[error("session IDs exhausted")]
    SessionIdsExhausted,

    #[error("poisoned lock encountered")]
    /// Registry state could not be accessed because a lock was poisoned.
    PoisonedLock,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(transparent)]
/// Identifier for one peer connection session.
pub struct SessionId(
    /// Numeric session id.
    pub u64,
);

#[cfg(test)]
mod tests {
    use super::*;
    use std::panic::{AssertUnwindSafe, catch_unwind};

    fn test_node(byte: u8) -> NodeId {
        let mut bytes = [0u8; 64];
        bytes[63] = byte;
        NodeId::new(bytes)
    }

    #[test]
    fn test_peer_registry_default_is_empty() {
        let registry = PeerRegistry::default();
        let peer = test_node(1);

        assert_eq!(registry.connected(peer), Ok(None));
        assert_eq!(
            registry.record(peer),
            Err(PeerRegistryError::UnknownPeer { peer })
        );
    }

    #[test]
    fn test_connect_registers_peer_and_active_session() {
        let registry = PeerRegistry::new();
        let peer = test_node(2);

        let peer_ref = registry.connect(peer).expect("peer should connect");
        let connected = registry
            .connected(peer)
            .expect("connected lookup should succeed")
            .expect("peer should be connected");
        let record = registry.record(peer).expect("peer record should exist");

        assert_eq!(connected, peer_ref);
        assert_eq!(record.node, peer);
        assert!(!record.malicious);
        assert_eq!(record.strikes, 0);
    }

    #[test]
    fn test_connect_rejects_already_connected_peer() {
        let registry = PeerRegistry::new();
        let peer = test_node(3);

        assert!(registry.connect(peer).is_ok());
        assert_eq!(
            registry.connect(peer),
            Err(PeerRegistryError::PeerAlreadyConnected { peer })
        );
    }

    #[test]
    fn test_disconnect_removes_active_session_but_keeps_record() {
        let registry = PeerRegistry::new();
        let peer = test_node(4);
        let peer_ref = registry.connect(peer).expect("peer should connect");

        let session = registry
            .disconnect(peer)
            .expect("disconnect should succeed")
            .expect("session should be returned");

        assert_eq!(session.node, peer);
        assert_eq!(session.id, peer_ref.session);
        assert_eq!(registry.connected(peer), Ok(None));
        assert_eq!(registry.record(peer).unwrap().node, peer);
    }

    #[test]
    fn test_disconnect_rejects_disconnected_peer() {
        let registry = PeerRegistry::new();
        let peer = test_node(5);

        assert_eq!(
            registry.disconnect(peer),
            Err(PeerRegistryError::DisconnectedPeer { peer })
        );
    }

    #[test]
    fn test_connect_rejects_malicious_record() {
        let registry = PeerRegistry::new();
        let peer = test_node(6);
        registry.registry.write().unwrap().insert(
            peer,
            Arc::new(PeerRecord {
                node: peer,
                malicious: true,
                strikes: 1,
            }),
        );

        assert_eq!(
            registry.connect(peer),
            Err(PeerRegistryError::MaliciousPeer { peer })
        );
        let message = PeerRegistryError::MaliciousPeer { peer }.to_string();
        assert!(message.contains("malicious peer"));
        assert_eq!(registry.connected(peer), Ok(None));
    }

    #[test]
    fn test_registry_lock_poisoning_is_reported() {
        let registry = PeerRegistry::new();
        let peer = test_node(7);

        let _ = catch_unwind(AssertUnwindSafe(|| {
            let _guard = registry.registry.write().unwrap();
            panic!("poison registry lock");
        }));

        assert_eq!(registry.connect(peer), Err(PeerRegistryError::PoisonedLock));
        assert_eq!(registry.record(peer), Err(PeerRegistryError::PoisonedLock));
    }

    #[test]
    fn test_connected_lock_poisoning_is_reported() {
        let registry = PeerRegistry::new();
        let peer = test_node(8);

        let _ = catch_unwind(AssertUnwindSafe(|| {
            let _guard = registry.connected.write().unwrap();
            panic!("poison connected lock");
        }));

        assert_eq!(
            registry.connected(peer),
            Err(PeerRegistryError::PoisonedLock)
        );
        assert_eq!(
            registry.disconnect(peer),
            Err(PeerRegistryError::PoisonedLock)
        );
    }
}
