//! Public network snapshots and operator requests.

use super::*;

/// A committed domain notification for a public subscriber.
pub enum NetworkObservation {
    /// A signed transaction has entered the native transaction pool.
    Transaction([u8; 32]),
    /// A DAG block has entered the native graph. The bytes encode the committed object.
    Dag(Vec<u8>),
}

#[derive(Default)]
pub(super) struct ObservationQueue {
    pending: VecDeque<NetworkObservation>,
    block_bytes: usize,
}

impl Worker {
    pub(super) fn can_observe(&self) -> bool {
        self.observations.as_ref().is_none_or(|queue| {
            let queue = queue.lock().expect("network observation lock");
            queue.pending.len() < 4096 && queue.block_bytes < 16 * 1024 * 1024
        })
    }

    pub(super) fn observe(&mut self, observation: NetworkObservation) {
        if let Some(queue) = &self.observations {
            let mut queue = queue.lock().expect("network observation lock");
            if let NetworkObservation::Dag(bytes) = &observation {
                queue.block_bytes += bytes.len();
            }
            queue.pending.push_back(observation);
        }
    }
}
use rustaxa_consensus::network::service::*;
use rustaxa_network::discovery::DiscoveryPeer;

/// Public facts about one peer that completed native status admission.
pub struct NetworkPeerStatus {
    /// Authenticated peer and connection identity.
    pub peer: PeerRef,
    /// Negotiated tarcap version.
    pub lane: u32,
    /// Remote TCP address.
    pub address: SocketAddr,
    /// Advertised finalized chain size.
    pub chain_size: u64,
    /// Advertised maximum DAG level.
    pub dag_level: u64,
    /// Advertised PBFT round.
    pub round: u64,
    /// Whether the peer advertises sync in progress.
    pub syncing: bool,
}

impl From<&PeerState> for NetworkPeerStatus {
    fn from(peer: &PeerState) -> Self {
        Self {
            peer: peer.session.clone(),
            lane: peer.lane,
            address: peer.address,
            chain_size: peer.chain_size,
            dag_level: peer.dag_level,
            round: peer.round,
            syncing: peer.syncing,
        }
    }
}

impl ProductionNetworkHost {
    /// Takes committed notifications in order without waiting for socket sends.
    pub fn take_observations(&self) -> Result<Vec<NetworkObservation>> {
        let Some(queue) = &self.observations else {
            return Ok(Vec::new());
        };
        let mut queue = queue
            .lock()
            .map_err(|_| anyhow::anyhow!("network observation lock poisoned"))?;
        Ok(std::mem::take(&mut *queue).pending.into())
    }
    /// Reports whether the native worker is running.
    pub fn is_running(&self) -> bool {
        !self.stop.load(Ordering::Acquire)
    }

    pub(super) fn with_worker<T>(&self, read: impl FnOnce(&mut Worker) -> Result<T>) -> Result<T> {
        let mut worker = self
            .state
            .lock()
            .map_err(|_| anyhow::anyhow!("network scheduler lock poisoned"))?;
        read(worker.as_mut().context("network scheduler stopped")?)
    }

    /// Returns the queued packet count across both lanes.
    pub fn queued_packets(&self) -> Result<usize> {
        self.with_worker(|worker| Ok(worker.socket.queued_packets()))
    }

    /// Returns proven UDP node endpoints.
    pub fn nodes(&self) -> Result<Vec<DiscoveryPeer>> {
        self.with_worker(|worker| {
            Ok(worker
                .discovery
                .as_ref()
                .map_or_else(Vec::new, discovery_io::DiscoveryIo::nodes))
        })
    }

    /// Returns live peers that passed native status admission.
    pub fn peers(&self) -> Result<Vec<NetworkPeerStatus>> {
        self.with_worker(|worker| {
            Ok(worker
                .peers
                .values()
                .filter(|peer| peer.ready && worker.socket.is_live(&peer.session))
                .map(NetworkPeerStatus::from)
                .collect())
        })
    }

    /// Returns the best serviceable peer under native PBFT selection policy.
    pub fn best_peer(&self) -> Result<Option<NetworkPeerStatus>> {
        self.with_worker(|worker| {
            let local = worker.query.consensus_live_status()?;
            let selection = plan_max_chain_peer_selection(NetworkPeerSelectionFacts {
                local_pbft_syncing_period: local.syncing_period,
                candidates: worker
                    .peers
                    .values()
                    .filter(|peer| peer.ready && worker.socket.is_live(&peer.session))
                    .map(PeerState::sync_candidate)
                    .collect(),
            });
            Ok(selection
                .has_peer
                .then(|| worker.peers.get(&NodeId::new(selection.peer_id)))
                .flatten()
                .map(NetworkPeerStatus::from))
        })
    }

    /// Returns sync state using the monotonic clock of the lifecycle commands.
    pub fn sync_status(&self) -> Result<NetworkPbftSyncSnapshot> {
        self.with_worker(|worker| worker.query.pbft_sync_status(worker.now_ms()))
    }

    /// Requests a pillar vote bundle from the native-selected peer.
    pub fn request_pillar_votes(&self, period: u64, hash: [u8; 32]) -> Result<()> {
        self.with_worker(|worker| {
            let local = worker.query.consensus_live_status()?;
            let source = worker.egress_id()?;
            worker.plan_egress(NetworkEgressPrepareRequest {
                family: NETWORK_EGRESS_FAMILY_PILLAR_VOTES_REQUEST,
                transport_lane: 0,
                source_payload_id: source,
                source_peer_id: [0; 64],
                rebroadcast: false,
                object_hash: hash,
                payload_bytes: period.to_be_bytes().to_vec(),
                related_payload_bytes: local.syncing_period.to_be_bytes().to_vec(),
            })
        })
    }
}
