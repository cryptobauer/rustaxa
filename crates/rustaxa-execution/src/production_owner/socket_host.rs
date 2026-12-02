//! Runs the Rust socket scheduler against the validator's native application owners.

mod dag;
mod diagnostics;
mod discovery_io;
mod effects;
mod packets;
mod pbft_sync;
mod queries;
mod runtime_transport;
mod scheduler;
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
    peers::PeerRef,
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
    packet_queue_depth: AtomicUsize,
    packet_queue_limit: usize,
    sync: RwLock<SyncStatus>,
    sync_metrics: Option<Arc<Mutex<SyncMetricsSnapshot>>>,
}

impl RuntimeStatus {
    fn new(packet_queue_limit: usize, metrics_enabled: bool) -> Self {
        Self {
            packet_queue_depth: AtomicUsize::new(0),
            packet_queue_limit,
            sync: RwLock::default(),
            sync_metrics: metrics_enabled.then(Arc::default),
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
    /// Binds a listener and starts network work on a dedicated Rust thread.
    pub fn start(
        application: &ProductionApplication,
        settings: ProductionNetworkSettings,
    ) -> Result<Self> {
        Self::start_inner(
            application,
            settings,
            None,
            |socket, discovery, chain_id| {
                bind_transport(
                    SocketSettings {
                        listen: socket.listen,
                        max_peers: socket.max_peers,
                    },
                    &socket.secret,
                    discovery,
                    chain_id,
                )
            },
        )
    }

    /// Starts TCP and discovery with wallet zero of the consensus key owner.
    /// Slashing uses the same owner's ordered wallets.
    pub fn start_with_keys(
        application: &ProductionApplication,
        settings: ProductionNetworkSettings<SocketSettings>,
        keys: Arc<ProductionNodeKeys>,
    ) -> Result<Self> {
        ensure!(
            settings.wallet_secrets.is_empty(),
            "native network requires a single key owner"
        );
        let key = keys.network_key()?;
        Self::start_inner(
            application,
            settings,
            Some(keys),
            move |socket, discovery, chain_id| bind_transport(socket, &key, discovery, chain_id),
        )
    }

    fn start_inner<S>(
        application: &ProductionApplication,
        settings: ProductionNetworkSettings<S>,
        keys: Option<Arc<ProductionNodeKeys>>,
        bind: impl FnOnce(
            S,
            Option<ValidatorDiscovery>,
            u64,
        ) -> Result<(SocketHost, Option<discovery_io::DiscoveryIo>)>,
    ) -> Result<Self> {
        ensure!(
            !settings.transaction_interval.is_zero(),
            "zero transaction gossip interval"
        );
        let (mut socket, discovery) = bind(settings.socket, settings.discovery, settings.chain_id)?;
        let queue_limit = settings.pressure.queue_limit;
        socket.configure_pressure(settings.pressure);
        let connection_metrics = socket.connection_metrics();
        let shutdown = socket.shutdown_handle();
        let worker_shutdown = shutdown.clone();
        let address = socket.address();
        let discovery_address = discovery.as_ref().map(discovery_io::DiscoveryIo::address);
        let stop = Arc::new(AtomicBool::new(false));
        let ready = Arc::new(AtomicUsize::new(0));
        let keys = match keys {
            Some(keys) => keys,
            None => Arc::new(ProductionNodeKeys::from_legacy_keys(
                settings.wallet_secrets,
            )?),
        };
        let slashing_submitters = vote_slashing::slashing_submitters(&keys);
        let observations = settings
            .public_observations
            .then(|| Arc::new(Mutex::new(queries::ObservationQueue::default())));
        let runtime = Arc::new(RuntimeStatus::new(queue_limit, settings.metrics_enabled));
        let clock_start = Instant::now();
        let expects_peers = discovery
            .as_ref()
            .is_some_and(discovery_io::DiscoveryIo::expects_peers);
        let state = Arc::new(Mutex::new(Some(Worker {
            socket,
            client: application.network_client(),
            query: application.query_client(),
            peers: BTreeMap::new(),
            blacklist: HashMap::new(),
            blacklist_timeout: settings.peer_blacklist_timeout,
            disable_peer_blacklist: settings.disable_peer_blacklist,
            transaction_cache_size: settings.transaction_cache_size,
            next_egress_id: 1 << 63,
            chain_id: settings.chain_id,
            keys,
            slashing_submitters,
            vote_accepting_periods: settings.vote_accepting_periods,
            vote_accepting_rounds: settings.vote_accepting_rounds,
            vote_accepting_steps: settings.vote_accepting_steps,
            sync_level_size: settings.sync_level_size,
            clock_start,
            peer_log: diagnostics::PeerLog::new(clock_start, expects_peers),
            sync_session: None,
            sync_log: Default::default(),
            sync_metrics: runtime.sync_metrics.clone(),
            discovery,
            observations: observations.clone(),
        })));
        let worker_state = state.clone();
        let worker_runtime = runtime.clone();
        let (malicious_reports, reports) = sync_channel(32);
        let worker_stop = stop.clone();
        let worker_ready = ready.clone();
        let handle = thread::Builder::new()
            .name("tarcap-scheduler".into())
            .spawn(move || {
                let result = Worker::run(
                    &worker_state,
                    &worker_stop,
                    &worker_ready,
                    settings.transaction_interval,
                    &worker_runtime,
                    reports,
                );
                worker_stop.store(true, Ordering::Release);
                worker_shutdown.stop();
                let stopped_worker = worker_state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take();
                if let Some(mut worker) = stopped_worker {
                    if let Some(discovery) = &worker.discovery {
                        discovery.save();
                    }
                    worker.end_host_sync();
                }
                worker_ready.store(0, Ordering::Release);
                worker_runtime
                    .packet_queue_depth
                    .store(0, Ordering::Release);
                *worker_runtime
                    .sync
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = SyncStatus::default();
                if let Err(error) = result {
                    tracing::error!(target: "rustaxa::network", event = "network_worker_failed",
                        error = %format_args!("{error:#}"), "Network worker stopped");
                }
            })?;
        Ok(Self {
            address,
            discovery_address,
            ready,
            stop,
            worker: Mutex::new(Some(handle)),
            state,
            runtime,
            connection_metrics,
            malicious_reports,
            shutdown,
            observations,
        })
    }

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
    sync_log: pbft_sync::SyncLog,
    sync_metrics: Option<Arc<Mutex<SyncMetricsSnapshot>>>,
    discovery: Option<discovery_io::DiscoveryIo>,
    observations: Option<Arc<Mutex<queries::ObservationQueue>>>,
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
    hashes: HashSet<[u8; 32]>,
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
            self.socket.disconnect(peer, USER_REASON);
        }
    }

    fn mark_malicious(&mut self, peer: &PeerRef) {
        if !self.disable_peer_blacklist {
            self.blacklist.insert(peer.node, Instant::now());
        }
    }
}
