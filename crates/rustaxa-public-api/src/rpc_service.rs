//! Native JSON-RPC registration and shared HTTP/WebSocket method state.

use crate::metrics::Metrics;
use crate::metrics::delivery::Delivery;
use crate::rpc::{Dispatcher, FilterState, chain::ChainRpcConfig};
use crate::{http, rpc_http, websocket};
use rustaxa_execution::production_owner::socket_host::ProductionNetworkHost;
use rustaxa_execution::{ProductionApplication, ProductionQueryClient};
use std::collections::VecDeque;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[cfg(test)]
mod tests;

const OBSERVATION_STALL_THRESHOLD: Duration = Duration::from_secs(5);

/// Immutable startup inputs for both JSON-RPC listeners.
#[derive(serde::Deserialize)]
pub struct RpcSettings {
    pub address: IpAddr,
    pub http_port: Option<u16>,
    pub ws_port: Option<u16>,
    pub workers: usize,
    pub chain_id: u64,
    pub address_bytes: [u8; 20],
    pub gas_limit: u64,
    pub test: bool,
    pub debug: bool,
    pub chain: ChainRpcConfig,
}

enum Commit {
    Transaction([u8; 32]),
    Dag { bytes: Vec<u8>, hash: [u8; 32] },
    Finalized { number: u64, hash: [u8; 32] },
    Pillar { bytes: Vec<u8>, hash: [u8; 32] },
}

impl Commit {
    fn kind(&self) -> &'static str {
        match self {
            Self::Transaction(_) => "transaction",
            Self::Dag { .. } => "dag_block",
            Self::Finalized { .. } => "finalized_block",
            Self::Pillar { .. } => "pillar_block",
        }
    }

    fn period(&self) -> Option<u64> {
        match self {
            Self::Finalized { number, .. } => Some(*number),
            _ => None,
        }
    }
}

struct BlockedObservation {
    started_at: Instant,
    warned: bool,
}

struct QueuedObservation {
    event: Commit,
    queued_at: Option<Instant>,
}

#[derive(Default)]
struct PendingObservations {
    queue: VecDeque<QueuedObservation>,
    in_flight: usize,
    oldest_in_flight: Option<Instant>,
}

impl PendingObservations {
    fn set_in_flight(&mut self, in_flight: &VecDeque<QueuedObservation>) {
        self.in_flight = in_flight.len();
        self.oldest_in_flight = in_flight.front().and_then(|item| item.queued_at);
    }

    fn update_metrics(&self, metrics: &Delivery) {
        metrics.update_observations(
            self.in_flight + self.queue.len(),
            self.oldest_in_flight
                .or_else(|| self.queue.front().and_then(|item| item.queued_at)),
        );
    }
}

#[derive(Default)]
struct Observations {
    pending: Mutex<PendingObservations>,
    blocked: Mutex<Option<BlockedObservation>>,
    metrics: Option<Arc<Metrics>>,
}

impl Observations {
    fn push(&self, event: Commit) {
        let metrics = self.metrics.as_ref().map(|metrics| metrics.delivery());
        let mut pending = self.pending.lock().expect("RPC observations");
        pending.queue.push_back(QueuedObservation {
            event,
            queued_at: metrics.map(|_| Instant::now()),
        });
        if let Some(metrics) = metrics {
            pending.update_metrics(metrics);
        }
    }

    fn drain(
        &self,
        mut deliver: impl FnMut(&Commit) -> anyhow::Result<()>,
        now: impl Fn() -> Instant,
    ) {
        // Serialize drains so the same head remains first across retries.
        let mut blocked = self.blocked.lock().expect("RPC observation drain");
        let metrics = self.metrics.as_ref().map(|metrics| metrics.delivery());
        let mut pending = {
            let mut state = self.pending.lock().expect("RPC observations");
            let queue = std::mem::take(&mut state.queue);
            if metrics.is_some() {
                state.set_in_flight(&queue);
            }
            queue
        };
        while let Some(item) = pending.pop_front() {
            if let Some(metrics) = metrics.filter(|_| blocked.is_some()) {
                metrics.retry_observation();
            }
            if deliver(&item.event).is_err() {
                let observation_kind = item.event.kind();
                let period = item.event.period();
                pending.push_front(item);
                let pending_count = {
                    let mut state = self.pending.lock().expect("RPC observations");
                    pending.append(&mut state.queue);
                    let count = pending.len();
                    state.queue = pending;
                    if let Some(metrics) = metrics {
                        state.in_flight = 0;
                        state.oldest_in_flight = None;
                        state.update_metrics(metrics);
                    }
                    count
                };
                let now = now();
                let blocked = blocked.get_or_insert(BlockedObservation {
                    started_at: now,
                    warned: false,
                });
                let elapsed = now.duration_since(blocked.started_at);
                if !blocked.warned && elapsed >= OBSERVATION_STALL_THRESHOLD {
                    blocked.warned = true;
                    tracing::warn!(target: "rustaxa::rpc", event = "observation_delivery_stalled",
                        observation_kind, pending_count, period, elapsed_ms = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX),
                        "RPC observation delivery remains blocked");
                }
                break;
            }
            if let Some(metrics) = metrics {
                let mut state = self.pending.lock().expect("RPC observations");
                state.set_in_flight(&pending);
                state.update_metrics(metrics);
            }
            if let Some(blocked) = blocked.take().filter(|blocked| blocked.warned) {
                let pending_count =
                    pending.len() + self.pending.lock().expect("RPC observations").queue.len();
                tracing::info!(target: "rustaxa::rpc", event = "observation_delivery_resumed",
                    observation_kind = item.event.kind(), pending_count, period = item.event.period(),
                    elapsed_ms = u64::try_from(now().duration_since(blocked.started_at).as_millis()).unwrap_or(u64::MAX),
                    "RPC observation delivery resumed");
            }
        }
    }
}

/// Owns the enabled JSON-RPC sockets and their shared handler state.
pub struct RpcService {
    filters: Arc<FilterState>,
    events: Arc<websocket::Events>,
    query: ProductionQueryClient,
    observations: Observations,
    filter_period: Mutex<Option<u64>>,
    http: Option<http::Listener>,
    websocket: Option<websocket::Listener>,
}

impl RpcService {
    /// Registers methods once and binds the selected endpoints. An HTTP bind
    /// error fails startup. A WebSocket bind error leaves HTTP available.
    pub fn start(
        settings: RpcSettings,
        owner: &ProductionApplication,
        network: &Arc<ProductionNetworkHost>,
        metrics: Option<Arc<Metrics>>,
    ) -> anyhow::Result<Self> {
        let mut dispatcher = Dispatcher::new();
        let query = owner.query_client();
        let filters = Arc::new(FilterState::default());
        let events = Arc::new(websocket::Events::default());
        owner.observe_public_submission({
            let filters = Arc::downgrade(&filters);
            let events = Arc::downgrade(&events);
            move |hash| {
                if let Some(filters) = filters.upgrade() {
                    filters.observe_pending_transaction(hash);
                }
                if let Some(events) = events.upgrade() {
                    events.observe_pending_transaction(hash);
                }
            }
        });
        let observe = |_| {};
        dispatcher.register_eth_config(settings.chain_id, settings.address_bytes);
        dispatcher.register_net_version(settings.chain_id);
        dispatcher.register_modules(settings.test, settings.debug);
        dispatcher.register_block_number(query.clone());
        dispatcher.register_eth_block_reads(query.clone());
        dispatcher.register_eth_account_reads(query.clone());
        dispatcher.register_eth_execution(query.clone(), settings.gas_limit);
        dispatcher.register_eth_submission(owner.clone(), observe);
        dispatcher.register_eth_filters(query.clone(), Arc::clone(&filters));
        dispatcher.register_network_status(query.clone(), Some(Arc::clone(network)));
        dispatcher.register_chain_methods(query.clone(), settings.chain);
        if settings.test {
            dispatcher.register_test_methods(
                owner.clone(),
                Some(Arc::clone(network)),
                settings.address_bytes,
                settings.chain_id,
                observe,
            );
        }
        if settings.debug {
            dispatcher.register_debug_methods(query.clone(), settings.gas_limit);
        }

        let dispatcher = Arc::new(dispatcher);
        let http = settings
            .http_port
            .map(|port| {
                rpc_http::bind(
                    SocketAddr::new(settings.address, port),
                    settings.workers,
                    Arc::clone(&dispatcher),
                    metrics.clone(),
                )
            })
            .transpose()?;
        let observations = Observations {
            metrics: metrics.clone(),
            ..Observations::default()
        };
        let websocket = settings.ws_port.and_then(|port| {
            let address = SocketAddr::new(settings.address, port);
            match websocket::Listener::bind_with_events(
                address,
                settings.workers,
                dispatcher,
                metrics,
                Arc::clone(&events),
            ) {
                Ok(listener) => Some(listener),
                Err(error) => {
                    http::Service::Rpc.bind_failed("websocket", address, &error);
                    None
                }
            }
        });
        Ok(Self {
            filters,
            events,
            query,
            observations,
            filter_period: Mutex::default(),
            http,
            websocket,
        })
    }

    /// Closes the HTTP socket and joins its workers.
    pub fn stop_http(&mut self) {
        drop(self.http.take());
    }

    /// Starts WebSocket shutdown without blocking observation producers.
    /// Upgraded sessions can still receive notifications.
    pub fn quiesce_websocket(&self) {
        if let Some(listener) = &self.websocket {
            listener.quiesce();
        }
    }

    /// Gives WebSocket clients a bounded time to receive queued notifications.
    /// Call after the final observation drain.
    pub fn finish_websocket(&mut self) {
        if let Some(mut listener) = self.websocket.take() {
            listener.finish();
        }
    }

    /// Returns the bound HTTP address when it is available.
    pub fn http_address(&self) -> Option<SocketAddr> {
        self.http.as_ref().map(http::Listener::address)
    }

    /// Returns the bound WebSocket address when it is available.
    pub fn websocket_address(&self) -> Option<SocketAddr> {
        self.websocket.as_ref().map(websocket::Listener::address)
    }

    /// Delivers an accepted network transaction to filters and subscribers.
    pub fn observe_network_transaction(&self, hash: [u8; 32]) {
        self.filters.observe_pending_transaction(hash);
        self.events.observe_pending_transaction(hash);
    }

    /// Appends a committed observation without reading storage inside consensus.
    pub fn queue_observation(&self, kind: u8, number: u64, hash: [u8; 32], bytes: &[u8]) {
        let event = match kind {
            1 => Commit::Transaction(hash),
            2 => Commit::Dag {
                bytes: bytes.to_vec(),
                hash,
            },
            3 => Commit::Pillar {
                bytes: bytes.to_vec(),
                hash,
            },
            4 => Commit::Finalized { number, hash },
            _ => return,
        };
        self.observations.push(event);
    }

    /// Delivers committed observations in order. Retains the first failed read
    /// and the observations after it for the next dispatcher turn.
    pub fn drain_observations(&self) {
        self.observations.drain(
            |event| match event {
                Commit::Transaction(hash) => {
                    self.observe_network_transaction(*hash);
                    Ok(())
                }
                Commit::Dag { bytes, hash } => self.events.observe_dag_block(bytes, Some(*hash)),
                Commit::Finalized { number, hash } => self.observe_finalized(*number, *hash),
                Commit::Pillar { bytes, hash } => {
                    self.observe_pillar(bytes, *hash);
                    Ok(())
                }
            },
            Instant::now,
        );
    }

    /// Delivers an accepted DAG block from the identity of its canonical bytes.
    pub fn observe_dag_bytes(&self, bytes: &[u8]) -> anyhow::Result<()> {
        self.events.observe_dag_block(bytes, None)
    }

    fn observe_finalized(&self, number: u64, hash: [u8; 32]) -> anyhow::Result<()> {
        let mut delivered = self
            .filter_period
            .lock()
            .expect("RPC finalized filter period");
        if delivered.is_none_or(|last| last < number) {
            self.filters
                .observe_finalized_block(&self.query, number, hash)?;
            *delivered = Some(number);
        }
        self.events
            .observe_finalized_block(&self.query, number, hash)
    }

    fn observe_pillar(&self, bytes: &[u8], hash: [u8; 32]) {
        match rustaxa_types::PillarBlockData::decode_rlp(bytes) {
            Ok(data) if data.pillar_block.hash().0 == hash => {
                self.events.observe_pillar_block(data)
            }
            Ok(_) => tracing::warn!(target: "rustaxa::rpc", event = "pillar_observation_rejected",
                reason = "hash_mismatch", "Cannot publish pillar observation"),
            Err(_) => tracing::warn!(target: "rustaxa::rpc", event = "pillar_observation_rejected",
                reason = "invalid_encoding", "Cannot publish pillar observation"),
        }
    }
}
