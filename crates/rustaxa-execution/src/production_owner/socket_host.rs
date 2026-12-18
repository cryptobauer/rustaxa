//! Runs the Rust socket scheduler against the validator's native application owners.

mod startup;

#[cfg(feature = "packet_pipeline_bench")]
/// Socket-free adapter for the native packet benchmark.
pub mod benchmark;
#[cfg(feature = "packet_pipeline_bench")]
mod benchmark_sink;

mod dag;
mod deferred_sync;
mod diagnostics;
mod discovery_io;
mod effects;
mod packet_observation;
mod packets;
mod pbft_sync;
mod queries;
mod runtime_transport;
mod scheduler;
#[cfg(feature = "packet_pipeline_bench")]
#[doc(hidden)]
pub mod slow_peer_benchmark;
mod vote_slashing;
mod votes;

use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    net::SocketAddr,
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{SyncSender, sync_channel},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use rustaxa_consensus::network::service::{
    NETWORK_INGRESS_STATUS_TRANSACTION_PACKET_MALFORMED,
    NETWORK_INGRESS_STATUS_TRANSACTION_PACKET_TOO_LARGE,
    NETWORK_INGRESS_STATUS_TRANSACTION_REJECTED, NETWORK_OBJECT_KIND_DAG_BLOCK,
    NETWORK_OBJECT_KIND_PBFT_BLOCK, NETWORK_OBJECT_KIND_PBFT_VOTE, NETWORK_OBJECT_KIND_PILLAR_VOTE,
    NETWORK_OBJECT_KIND_TRANSACTION,
};
use rustaxa_consensus::*;
use rustaxa_network::{
    events::{NetworkEvent, PacketSource},
    host::{
        ConnectionMetrics, HostConfig, HostEvent, PressureConfig, SocketHost, SocketSettings,
        SocketShutdown,
    },
    packet::PacketType,
    peers::{PeerRef, SessionId},
    telemetry::PacketCollector,
    transport::SessionInfo,
};
use rustaxa_types::ethereum::NodeId;
use zeroize::Zeroizing;

use super::{
    ProductionApplication, ProductionNetworkClient, ProductionNodeKeys, ProductionQueryClient,
};
pub use discovery_io::ValidatorDiscovery;
pub use pbft_sync::{SyncBatchOutcome, SyncMetricsSnapshot, SyncRetryReason};
pub use queries::{NetworkObservation, NetworkPeerStatus};
pub use rustaxa_network::host::{ConnectionDirectionMetrics, ConnectionMetricsSnapshot};

const BAD_PROTOCOL: u8 = 2;
const USER_REASON: u8 = 0x10;
const PING_INTERVAL: Duration = Duration::from_secs(30);
const STATUS_INTERVAL: Duration = Duration::from_secs(4);

/// Validator transport and timing settings. Native callers use public socket
/// settings. Legacy callers use the socket settings with a static key.
pub struct ProductionNetworkSettings<S = HostConfig> {
    /// Local socket configuration.
    pub socket: S,
    /// Interval between transaction gossip plans.
    pub transaction_interval: Duration,
    /// Delay before readmitting a peer disconnected for a malicious transaction packet.
    pub peer_blacklist_timeout: Duration,
    /// Allows readmission after disconnect without applying a blacklist.
    pub disable_peer_blacklist: bool,
    /// Capacity of each peer's known-transaction cache.
    pub transaction_cache_size: usize,
    /// Chain ID used to sign network-selected slashing transactions.
    pub chain_id: u64,
    /// Ordered slashing keys for the legacy adapter. Native callers supply a
    /// shared key owner through `start_with_keys` and leave this field empty.
    pub wallet_secrets: Vec<Zeroizing<[u8; 32]>>,
    /// Maximum vote period lead accepted by this host.
    pub vote_accepting_periods: u64,
    /// Maximum vote round lead accepted by this host.
    pub vote_accepting_rounds: u64,
    /// Maximum vote step lead accepted by this host.
    pub vote_accepting_steps: u64,
    /// Configured number of periods per PBFT sync request.
    pub sync_level_size: u64,
    /// Native proposal scheduler queue-pressure limit.
    pub pressure: PressureConfig,
    /// UDP discovery for the validator; omitted by isolated TCP fixtures.
    pub discovery: Option<ValidatorDiscovery>,
    /// Retains committed transaction and DAG identities for the node shell.
    pub public_observations: bool,
    /// Collects network metrics from the first scheduler pass.
    pub metrics_enabled: bool,
}

/// Receives verified committed DAG block facts. The second argument indicates sync replay.
pub type CommittedDagObserver = dyn Fn(&DagBlockObservation, bool) + Send + Sync;

/// Optional observations for the local validator dashboard.
#[derive(Default)]
pub struct ProductionNetworkObservers {
    /// Packet counters and sampled paths.
    pub packets: Option<Arc<PacketCollector>>,
    /// Independent best-effort sink for committed DAG blocks.
    pub dag: Option<Arc<CommittedDagObserver>>,
}

impl ProductionNetworkObservers {
    fn enabled(&self) -> bool {
        self.packets.is_some() || self.dag.is_some()
    }
}

/// Owns the Rust transport worker and its native application clients.
/// Dropping the handle stops socket activity and waits for packet cleanup.
pub struct ProductionNetworkHost {
    address: SocketAddr,
    discovery_address: Option<SocketAddr>,
    ready: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    worker: Mutex<Option<JoinHandle<()>>>,
    state: Arc<Mutex<Option<Worker>>>,
    runtime: Arc<RuntimeStatus>,
    connection_metrics: ConnectionMetrics,
    malicious_reports: SyncSender<(PeerRef, u64)>,
    shutdown: SocketShutdown,
    observations: Option<Arc<Mutex<queries::ObservationQueue>>>,
}

struct RuntimeStatus {
    #[cfg(feature = "packet_pipeline_bench")]
    benchmark: Option<benchmark::SchedulerControl>,
    packet_queue_depth: AtomicUsize,
    packet_queue_limit: usize,
    sync: RwLock<SyncStatus>,
    sync_metrics: Option<Arc<Mutex<SyncMetricsSnapshot>>>,
    dashboard_peers: Option<Mutex<Option<DashboardPeerSample>>>,
}

type DashboardPeerSample = (usize, Option<u64>);

impl RuntimeStatus {
    fn new(packet_queue_limit: usize, metrics_enabled: bool, dashboard_enabled: bool) -> Self {
        Self {
            #[cfg(feature = "packet_pipeline_bench")]
            benchmark: None,
            packet_queue_depth: AtomicUsize::new(0),
            packet_queue_limit,
            sync: RwLock::default(),
            sync_metrics: metrics_enabled.then(Arc::default),
            dashboard_peers: dashboard_enabled.then(Mutex::default),
        }
    }

    fn packet_queue_over_limit(&self) -> bool {
        self.packet_queue_depth.load(Ordering::Acquire) > self.packet_queue_limit
    }

    fn metrics_status(&self) -> NetworkMetricsStatus {
        let sync = self
            .sync
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        NetworkMetricsStatus {
            sync_status_available: sync.available,
            sync_active: sync.active,
            sync_target_period: sync.advertised_target_period,
            packet_queue_available: true,
            packet_queue_depth: self.packet_queue_depth.load(Ordering::Acquire) as u64,
            packet_queue_limit: self.packet_queue_limit as u64,
        }
    }
}

#[derive(Default, PartialEq)]
struct SyncStatus {
    peer: Option<(PeerRef, u64)>,
    catch_up_target_period: Option<u64>,
    advertised_target_period: Option<u64>,
    available: bool,
    active: bool,
}

/// Scheduler status for the validator metrics collector.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NetworkMetricsStatus {
    /// Indicates that the native PBFT sync status query succeeded.
    pub sync_status_available: bool,
    /// Indicates that the native PBFT sync session is active.
    pub sync_active: bool,
    /// Finalized period advertised by the active source or the highest ready peer.
    pub sync_target_period: Option<u64>,
    /// Indicates that the scheduler can supply queue samples.
    pub packet_queue_available: bool,
    /// Number of packets in the scheduler queue across all lanes.
    pub packet_queue_depth: u64,
    /// Queue threshold above which the scheduler signals pressure.
    pub packet_queue_limit: u64,
}

impl ProductionNetworkHost {
    /// Returns the actual TCP listener address.
    pub fn address(&self) -> SocketAddr {
        self.address
    }

    /// Returns the bound UDP address when discovery is enabled.
    pub fn discovery_address(&self) -> Option<SocketAddr> {
        self.discovery_address
    }

    /// Returns the peer-advertised period while PBFT catch-up is in progress.
    pub fn sync_target_period(&self) -> Option<u64> {
        self.runtime
            .sync
            .read()
            .expect("sync snapshot lock")
            .catch_up_target_period
    }

    /// Reads the last scheduler sample without querying the worker or peers.
    pub fn metrics_status(&self) -> NetworkMetricsStatus {
        let mut status = self.runtime.metrics_status();
        if !self.is_running() {
            status.packet_queue_available = false;
            status.sync_status_available = false;
            status.sync_active = false;
            status.sync_target_period = None;
        }
        status
    }

    /// Reads connection counters without querying the scheduler or peers.
    pub fn connection_metrics_snapshot(&self) -> ConnectionMetricsSnapshot {
        self.connection_metrics.snapshot()
    }

    /// Reads PBFT sync measurements without querying the scheduler or peers.
    pub fn sync_metrics_snapshot(&self) -> Option<SyncMetricsSnapshot> {
        self.runtime
            .sync_metrics
            .as_ref()
            .map(|metrics| metrics.lock().expect("sync metrics lock").clone())
    }

    /// Stops new work and interrupts outstanding socket I/O without joining.
    pub fn request_stop(&self) {
        self.stop.store(true, Ordering::Release);
        self.shutdown.stop();
    }

    /// Stops socket I/O and waits for the scheduler and its final cleanup.
    pub fn stop_and_join(&self) {
        self.request_stop();
        let mut worker = self.worker.lock().expect("network worker lock");
        if let Some(handle) = worker.take()
            && handle.join().is_err()
        {
            tracing::error!(target: "rustaxa::network", event = "network_worker_panicked",
                "Network worker panicked");
        }
    }

    /// Reads the scheduler's count and highest period reported by ready live peers.
    pub fn dashboard_peer_sample(&self) -> Option<(usize, Option<u64>)> {
        if self.stop.load(Ordering::Acquire) {
            return None;
        }
        *self.runtime.dashboard_peers.as_ref()?.try_lock().ok()?
    }

    /// Returns a snapshot of peers that completed native status admission.
    pub fn ready_peers(&self) -> usize {
        self.ready.load(Ordering::Acquire)
    }
}

impl Drop for ProductionNetworkHost {
    fn drop(&mut self) {
        self.stop_and_join();
    }
}

fn bind_transport(
    settings: SocketSettings,
    key: &[u8; 32],
    discovery: Option<ValidatorDiscovery>,
    chain_id: u64,
) -> Result<(SocketHost, Option<discovery_io::DiscoveryIo>)> {
    let socket = SocketHost::bind_with_key(settings, key)?;
    let discovery = discovery
        .map(|config| discovery_io::DiscoveryIo::bind(config, socket.address(), chain_id, key))
        .transpose()?;
    Ok((socket, discovery))
}

struct Worker {
    socket: SocketHost,
    client: ProductionNetworkClient,
    query: ProductionQueryClient,
    peers: BTreeMap<NodeId, PeerState>,
    blacklist: HashMap<NodeId, Instant>,
    blacklist_timeout: Duration,
    disable_peer_blacklist: bool,
    transaction_cache_size: usize,
    next_egress_id: u64,
    chain_id: u64,
    keys: Arc<ProductionNodeKeys>,
    slashing_submitters: Vec<SlashingSubmitterIdentity>,
    vote_accepting_periods: u64,
    vote_accepting_rounds: u64,
    vote_accepting_steps: u64,
    sync_level_size: u64,
    clock_start: Instant,
    peer_log: diagnostics::PeerLog,
    sync_session: Option<pbft_sync::SyncSession>,
    deferred_sync: deferred_sync::Responses,
    deferred_relays: deferred_sync::Relays,
    sync_log: pbft_sync::SyncLog,
    sync_metrics: Option<Arc<Mutex<SyncMetricsSnapshot>>>,
    discovery: Option<discovery_io::DiscoveryIo>,
    observations: Option<Arc<Mutex<queries::ObservationQueue>>>,
    observers: ProductionNetworkObservers,
    packet_observation: packet_observation::DispatchObservation,
    #[cfg(feature = "packet_pipeline_bench")]
    benchmark_outcomes: Option<Box<benchmark::TerminalOutcomes>>,
    #[cfg(feature = "packet_pipeline_bench")]
    benchmark_dag_costs: Option<Box<benchmark::DagCostReport>>,
    #[cfg(feature = "packet_pipeline_bench")]
    slow_peer_trace: Option<Arc<slow_peer_benchmark::WriteTrace>>,
}

struct PeerState {
    session: PeerRef,
    lane: u32,
    ready: bool,
    syncing: bool,
    chain_size: u64,
    advertised_period: Option<u64>,
    dag_level: u64,
    round: u64,
    address: SocketAddr,
    light_node: bool,
    light_history: u64,
    known: [KnownObjects; 4],
    dag: dag::PeerDagState,
}

impl PeerState {
    fn known_index(kind: u8) -> Option<usize> {
        match kind {
            NETWORK_OBJECT_KIND_TRANSACTION => Some(0),
            NETWORK_OBJECT_KIND_DAG_BLOCK => Some(1),
            NETWORK_OBJECT_KIND_PBFT_BLOCK => Some(2),
            NETWORK_OBJECT_KIND_PBFT_VOTE | NETWORK_OBJECT_KIND_PILLAR_VOTE => Some(3),
            _ => None,
        }
    }

    fn knows(&self, kind: u8, hash: &[u8; 32]) -> bool {
        Self::known_index(kind).is_some_and(|index| self.known[index].hashes.contains(hash))
    }

    fn mark_known(&mut self, kind: u8, hash: [u8; 32], transaction_pool_size: usize) -> Result<()> {
        let index = Self::known_index(kind).context("unsupported known object kind")?;
        let (limit, evict) = if kind == NETWORK_OBJECT_KIND_TRANSACTION {
            (
                transaction_pool_size.saturating_mul(6) / 5,
                (transaction_pool_size / 10).max(1),
            )
        } else {
            (10_000, 1_000)
        };
        self.known[index].insert(hash, self.chain_size, limit, evict);
        Ok(())
    }
}

#[derive(Default)]
struct KnownObjects {
    hashes: rustaxa_consensus::transaction::queue::PeerKnowledge,
    order: VecDeque<([u8; 32], u64)>,
    last_chain_size: u64,
}

impl KnownObjects {
    fn insert(&mut self, hash: [u8; 32], chain_size: u64, limit: usize, evict: usize) {
        if !self.hashes.insert(hash) {
            return;
        }
        if chain_size > self.last_chain_size {
            self.last_chain_size = chain_size;
            while self
                .order
                .front()
                .is_some_and(|(_, period)| *period < chain_size.saturating_sub(10))
            {
                self.evict_oldest();
            }
        }
        self.order.push_back((hash, chain_size));
        if self.order.len() > limit {
            for _ in 0..evict.min(self.order.len()) {
                self.evict_oldest();
            }
        }
    }

    fn evict_oldest(&mut self) {
        let (oldest, _) = self.order.pop_front().expect("known object to evict");
        self.hashes.remove(&oldest);
    }
}

impl Worker {
    fn malicious_disconnect(&mut self, peer: &PeerRef) {
        if self.socket.is_live(peer) {
            self.mark_malicious(peer);
            self.disconnect_packet_peer(peer, USER_REASON);
        }
    }

    fn mark_malicious(&mut self, peer: &PeerRef) {
        if !self.disable_peer_blacklist {
            self.blacklist.insert(peer.node, Instant::now());
        }
    }
}

#[cfg(test)]
#[test]
fn periodic_transaction_knowledge_follows_session_eviction() {
    let mut objects = KnownObjects::default();
    for id in 1..=3 {
        objects.insert([id; 32], 1, 2, 1);
    }
    assert!(!objects.hashes.contains(&[1; 32]));
    assert!(objects.hashes.contains(&[2; 32]));
    objects.insert([4; 32], 12, 2, 1);
    assert!(!objects.hashes.contains(&[2; 32]));
    assert!(!objects.hashes.contains(&[3; 32]));
    assert!(objects.hashes.contains(&[4; 32]));
    let replacement = KnownObjects::default();
    assert!(!replacement.hashes.contains(&[4; 32]));
}
