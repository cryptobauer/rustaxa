//! Native JSON-RPC registration and shared HTTP/WebSocket method state.

use crate::metrics::Metrics;
use crate::rpc::{Dispatcher, FilterState, taraxa::TaraxaRpcConfig};
use crate::{http, rpc_http, websocket};
use rustaxa_execution::production_owner::socket_host::ProductionNetworkHost;
use rustaxa_execution::{ProductionApplication, ProductionQueryClient};
use std::collections::VecDeque;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};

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
    pub taraxa: TaraxaRpcConfig,
}

enum Commit {
    Transaction([u8; 32]),
    Dag { bytes: Vec<u8>, hash: [u8; 32] },
    Finalized { number: u64, hash: [u8; 32] },
    Pillar { bytes: Vec<u8>, hash: [u8; 32] },
}

/// Owns the enabled JSON-RPC sockets and their shared handler state.
pub struct RpcService {
    filters: Arc<FilterState>,
    events: Arc<websocket::Events>,
    query: ProductionQueryClient,
    pending: Mutex<VecDeque<Commit>>,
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
        dispatcher.register_taraxa(query.clone(), settings.taraxa);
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
            pending: Mutex::default(),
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
        self.pending
            .lock()
            .expect("RPC observations")
            .push_back(event);
    }

    /// Delivers committed observations in order. Retains the first failed read
    /// and the observations after it for the next dispatcher turn.
    pub fn drain_observations(&self) {
        let mut pending = std::mem::take(&mut *self.pending.lock().expect("RPC observations"));
        while let Some(event) = pending.front() {
            let observed = match event {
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
            };
            if observed.is_err() {
                let mut events = self.pending.lock().expect("RPC observations");
                pending.append(&mut events);
                *events = pending;
                break;
            }
            pending.pop_front();
        }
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
