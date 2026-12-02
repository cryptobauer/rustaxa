//! Runs the Rust socket scheduler against the validator's native application owners.

mod dag;
mod discovery_io;
mod effects;
mod packets;
mod pbft_sync;
mod queries;
mod runtime_transport;
mod vote_slashing;
mod votes;

use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    net::SocketAddr,
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{Receiver, SyncSender, sync_channel},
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
    host::{HostConfig, HostEvent, PressureConfig, SocketHost, SocketSettings, SocketShutdown},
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
pub use queries::{NetworkObservation, NetworkPeerStatus};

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
}

/// Owns the Rust transport worker and its native application clients.
/// Dropping the handle stops socket activity and waits for packet cleanup.
pub struct ProductionNetworkHost {
    address: SocketAddr,
    ready: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    worker: Mutex<Option<JoinHandle<()>>>,
    state: Arc<Mutex<Option<Worker>>>,
    runtime: Arc<RuntimeStatus>,
    malicious_reports: SyncSender<(PeerRef, u64)>,
    shutdown: SocketShutdown,
    observations: Option<Arc<Mutex<queries::ObservationQueue>>>,
}

#[derive(Default)]
struct RuntimeStatus {
    queue_over_limit: AtomicBool,
    sync_peer: RwLock<Option<(PeerRef, u64)>>,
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
        let shutdown = socket.shutdown_handle();
        let worker_shutdown = shutdown.clone();
        let address = socket.address();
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
            clock_start: Instant::now(),
            sync_session: None,
            queue_limit,
            discovery,
            observations: observations.clone(),
        })));
        let worker_state = state.clone();
        let runtime = Arc::new(RuntimeStatus::default());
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
                if let Err(error) = result {
                    eprintln!("Rust network scheduler stopped: {error:#}");
                }
            })?;
        Ok(Self {
            address,
            ready,
            stop,
            worker: Mutex::new(Some(handle)),
            state,
            runtime,
            malicious_reports,
            shutdown,
            observations,
        })
    }

    /// Returns the actual TCP listener address.
    pub fn address(&self) -> SocketAddr {
        self.address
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
        if let Some(handle) = worker.take() {
            let _ = handle.join();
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
    sync_session: Option<pbft_sync::SyncSession>,
    queue_limit: usize,
    discovery: Option<discovery_io::DiscoveryIo>,
    observations: Option<Arc<Mutex<queries::ObservationQueue>>>,
}

struct PeerState {
    session: PeerRef,
    lane: u32,
    ready: bool,
    syncing: bool,
    chain_size: u64,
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

    fn run(
        state: &Mutex<Option<Self>>,
        stop: &AtomicBool,
        ready: &AtomicUsize,
        interval: Duration,
        runtime: &RuntimeStatus,
        malicious_reports: Receiver<(PeerRef, u64)>,
    ) -> Result<()> {
        let mut next_ping = Instant::now() + PING_INTERVAL;
        let mut next_status = Instant::now() + STATUS_INTERVAL;
        let mut next_gossip = Instant::now() + interval;
        while !stop.load(Ordering::Acquire) {
            let mut guard = state
                .lock()
                .map_err(|_| anyhow::anyhow!("network scheduler lock poisoned"))?;
            let worker = guard.as_mut().context("network scheduler stopped")?;
            for source in malicious_reports.try_iter().take(32) {
                if worker.sync_peer().as_ref() == Some(&source) {
                    worker.malicious_disconnect(&source.0);
                }
            }
            let allow_proposals = worker
                .query
                .consensus_live_status()
                .is_ok_and(|status| status.sync_queue_size == 0);
            if let Ok(sync) = worker.query.pbft_sync_status(worker.now_ms()) {
                worker.socket.set_deep_sync(sync.deep_syncing);
            }
            let observation_capacity = worker.can_observe();
            let event = worker.socket.try_poll_filtered(allow_proposals, |kind| {
                observation_capacity
                    || !matches!(
                        kind,
                        PacketType::TransactionPacket
                            | PacketType::DagBlockPacket
                            | PacketType::DagSyncPacket
                    )
            })?;
            let idle = event.is_none();
            if let Some(event) = event {
                let result = match event {
                    HostEvent::Open(peer, info) => worker.open(peer, info),
                    HostEvent::Packet(packet) => worker.dispatch(packet),
                    HostEvent::Close { peer, malicious } => {
                        if malicious {
                            worker.mark_malicious(&peer);
                        }
                        if worker
                            .peers
                            .get(&peer.node)
                            .is_some_and(|state| state.session == peer)
                        {
                            worker.peers.remove(&peer.node);
                        }
                        worker.close_sync(&peer)
                    }
                };
                if let Err(error) = result {
                    eprintln!("Rust network event failed: {error:#}");
                }
                ready.store(
                    worker
                        .peers
                        .values()
                        .filter(|peer| peer.ready && worker.socket.is_live(&peer.session))
                        .count(),
                    Ordering::Release,
                );
                let mut lane_counts = [0; 2];
                for peer in worker
                    .peers
                    .values()
                    .filter(|peer| peer.ready && worker.socket.is_live(&peer.session))
                {
                    lane_counts[usize::from(peer.lane == 6)] += 1;
                }
                worker.socket.set_ready_counts(lane_counts);
            }
            let now = Instant::now();
            let active = ready.load(Ordering::Acquire);
            let Worker {
                discovery, socket, ..
            } = worker;
            if let Some(discovery) = discovery
                && let Err(error) = discovery.poll(socket, active, now)
            {
                eprintln!("Rust discovery poll failed: {error:#}");
            }
            if now >= next_ping {
                next_ping = now + PING_INTERVAL;
                worker.socket.ping_all();
            }
            if now >= next_status {
                next_status = now + STATUS_INTERVAL;
                let blacklist_timeout = worker.blacklist_timeout;
                if !blacklist_timeout.is_zero() {
                    worker.blacklist.retain(|_, since| {
                        now.duration_since(*since).as_secs() <= blacklist_timeout.as_secs()
                    });
                }
                if let Err(error) = worker.broadcast_status() {
                    eprintln!("Rust status broadcast failed: {error:#}");
                }
                if let Err(error) = worker.tick_sync() {
                    eprintln!("Rust PBFT sync tick failed: {error:#}");
                }
            }
            if let Err(error) = worker.retry_sync(now) {
                eprintln!("Rust PBFT sync retry failed: {error:#}");
            }
            if now >= next_gossip {
                next_gossip = now + interval;
                if let Err(error) = worker.gossip_transactions() {
                    eprintln!("Rust transaction gossip failed: {error:#}");
                }
            }
            runtime.queue_over_limit.store(
                worker.socket.queued_packets() > worker.queue_limit,
                Ordering::Release,
            );
            let sync_peer = worker.sync_peer();
            let mut published = runtime.sync_peer.write().expect("sync snapshot lock");
            if *published != sync_peer {
                *published = sync_peer;
            }
            drop(published);
            drop(guard);
            if idle {
                thread::sleep(Duration::from_millis(2));
            }
        }
        Ok(())
    }
}
