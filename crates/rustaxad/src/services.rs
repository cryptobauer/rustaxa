//! Owns the validator's network, public listeners, and observation delivery.

mod dashboard;
mod network;
mod progress;
mod rpc_config;

use anyhow::{Context, Result};
use rustaxa_config::{HostConnection, HostStartupSettings};
use rustaxa_consensus::{ConsensusObservationRequest, DagBlockView};
use rustaxa_execution::{
    ProductionApplication,
    production_owner::{
        ProductionNodeKeys, ProductionQueryClient,
        socket_host::{NetworkObservation, ProductionNetworkHost, ProductionNetworkObservers},
    },
};
use rustaxa_public_api::{
    graphql_service::{GraphqlService, GraphqlSettings},
    metrics_service::MetricsService,
    rpc_service::{RpcService, RpcSettings},
};
use serde_json::Value;
use std::net::IpAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;

use progress::Progress;

/// Keeps the public listeners alive until the daemon stops observation delivery.
pub(crate) struct Services {
    rpc: Option<RpcService>,
    graphql: Option<GraphqlService>,
    metrics: Option<MetricsService>,
    dashboard: Option<dashboard::Dashboard>,
    host: Arc<ProductionNetworkHost>,
    query: ProductionQueryClient,
    progress: Progress,
    observation_drain_failed: AtomicBool,
    all_listeners_bound: bool,
}

impl Services {
    /// Starts the peer host, metrics, and selected public listeners.
    /// A startup error closes the sockets bound during this call.
    pub(crate) fn start(
        application: &ProductionApplication,
        settings: &HostStartupSettings,
        keys: &Arc<ProductionNodeKeys>,
        version: &Value,
        restored_period: u64,
        log_drops: Arc<AtomicU64>,
    ) -> Result<Self> {
        let network = &settings.network;
        let address = network.listen_ip.parse::<IpAddr>()?;
        let identity = settings.wallets.first().context("Missing node identity")?;
        let rpc_plugin = settings.plugins.active.iter().any(|plugin| plugin == "RPC");
        let rpc_connection = configured(&network.rpc).filter(|_| rpc_plugin);
        let graphql_connection = configured(&network.graphql).filter(|_| rpc_plugin);
        let query = application.query_client();
        let dashboard = network
            .dashboard_port
            .map(|port| {
                let detail = query.clone();
                let diagnostics = query.clone();
                dashboard::Dashboard::bind(
                    port,
                    settings.chain_id,
                    identity.address,
                    settings
                        .wallets
                        .iter()
                        .map(|wallet| wallet.address)
                        .collect(),
                    move |request| detail.dashboard_detail(request),
                    move |key, kind, keep_running| {
                        diagnostics.dashboard_replay(key, kind, keep_running)
                    },
                )
            })
            .transpose()?;
        let observers =
            dashboard
                .as_ref()
                .map_or_else(ProductionNetworkObservers::default, |dashboard| {
                    let observations = Arc::clone(&dashboard.observations);
                    ProductionNetworkObservers {
                        packets: Some(Arc::clone(&dashboard.packets)),
                        dag: Some(Arc::new(move |bytes, historical| {
                            observations.peer_dag(bytes, historical)
                        })),
                    }
                });
        let host = Arc::new(ProductionNetworkHost::start_with_keys_and_observers(
            application,
            network::settings(settings, address, rpc_connection.is_some())?,
            Arc::clone(keys),
            observers,
        )?);
        let metrics = MetricsService::bind_configured(
            network.prometheus.first().map(|config| {
                (
                    network.listen_ip.as_str(),
                    config.port,
                    config.polling_interval_ms,
                )
            }),
            application,
            &host,
            restored_period,
            log_drops,
        )?;

        let mut services = Self {
            rpc: None,
            graphql: None,
            metrics,
            dashboard,
            host,
            query,
            progress: Progress::new(restored_period),
            observation_drain_failed: AtomicBool::new(false),
            all_listeners_bound: true,
        };
        if let Some(connection) = rpc_connection {
            services.rpc = Some(RpcService::start(
                RpcSettings {
                    address,
                    http_port: connection.has_http.then_some(connection.http_port),
                    ws_port: connection.has_ws.then_some(connection.ws_port),
                    workers: connection.threads.into(),
                    chain_id: settings.chain_id,
                    address_bytes: identity.address,
                    gas_limit: settings.dag_gas_limit,
                    test: settings.plugins.test_rpc,
                    debug: settings.plugins.debug_rpc,
                    chain: rpc_config::chain_config(settings, version)?,
                },
                application,
                &services.host,
                services.metrics.as_ref().map(MetricsService::registry),
            )?);
        }
        if let Some(connection) = graphql_connection {
            services.graphql = Some(GraphqlService::start(
                GraphqlSettings {
                    address,
                    http_port: connection.has_http.then_some(connection.http_port),
                    ws_port: connection.has_ws.then_some(connection.ws_port),
                    workers: connection.threads.into(),
                    chain_id: settings.chain_id,
                },
                application,
                &services.host,
                services.metrics.as_ref().map(MetricsService::registry),
            )?);
        }
        services.all_listeners_bound = [
            (
                rpc_connection,
                services
                    .rpc
                    .as_ref()
                    .and_then(RpcService::websocket_address),
            ),
            (
                graphql_connection,
                services
                    .graphql
                    .as_ref()
                    .and_then(GraphqlService::websocket_address),
            ),
        ]
        .into_iter()
        .all(|(connection, bound)| {
            !connection.is_some_and(|connection| connection.has_ws) || bound.is_some()
        });
        Ok(services)
    }

    /// Borrows the native peer host for the consensus transport port.
    pub(crate) fn host(&self) -> &ProductionNetworkHost {
        &self.host
    }

    /// Signals WebSocket workers to stop admitting requests without joining them.
    pub(crate) fn close_websocket_admission(&self) {
        if let Some(rpc) = &self.rpc {
            rpc.quiesce_websocket();
        }
    }

    /// Reports the actual bound addresses after the consensus runner starts.
    pub(crate) fn report_ready(&self, chain_id: u64, restored_period: u64, started: Instant) {
        let (event, message) = if self.all_listeners_bound {
            ("validator_ready", "Validator is ready")
        } else {
            (
                "validator_started_degraded",
                "Validator started with missing listeners",
            )
        };
        tracing::info!(target: "rustaxa::validator", event,
            version = env!("CARGO_PKG_VERSION"), chain_id, restored_period,
            peer_address = %self.host.address(),
            discovery_address = self.host.discovery_address().map(display),
            rpc_http_address = self.rpc.as_ref().and_then(RpcService::http_address).map(display),
            rpc_websocket_address = self.rpc.as_ref().and_then(RpcService::websocket_address).map(display),
            graphql_http_address = self.graphql.as_ref().and_then(GraphqlService::http_address).map(display),
            graphql_legacy_tcp_address = self.graphql.as_ref().and_then(GraphqlService::websocket_address).map(display),
            metrics_address = self.metrics.as_ref().map(MetricsService::address).map(display),
            dashboard_address = self.dashboard.as_ref().map(|dashboard| display(dashboard.listener.address())),
            elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX), message);
    }

    /// Queues a validated commit from the consensus callback without a storage read.
    pub(crate) fn publish_commit(
        &self,
        request: &ConsensusObservationRequest,
        dag: Option<&DagBlockView>,
    ) {
        if request.is_finalized_block()
            && self
                .progress
                .record_finalization(request.period, request.hash)
        {
            if let Some(metrics) = &self.metrics {
                metrics.observe_finalization(request.period, request.hash);
            }
            if let Some(dashboard) = &self.dashboard {
                dashboard
                    .observations
                    .finalized(request.period, request.hash);
            }
        }
        if let Some(dashboard) = &self.dashboard
            && let Some(dag) = dag
        {
            dashboard.observations.dag(dag, true, false);
        }
        if let Some(rpc) = &self.rpc {
            rpc.queue_observation(
                request.kind,
                request.period,
                request.hash,
                &request.canonical_rlp,
            );
        }
    }

    /// Delivers network observations and reports durable progress on the daemon tick.
    pub(crate) fn poll(&self) {
        if let Some(dashboard) = &self.dashboard {
            dashboard.poll(&self.host, || self.progress.finalization(), &self.query);
        }
        self.progress.report(|| {
            (
                self.host.sync_target_period(),
                self.query.consensus_live_status().ok(),
            )
        });
        if let Some(rpc) = &self.rpc {
            rpc.drain_observations();
            match self.host.take_observations() {
                Ok(events) => {
                    if self.observation_drain_failed.swap(false, Ordering::Relaxed) {
                        tracing::info!(target: "rustaxa::validator", event = "network_observations_recovered",
                            "Recovered network observation delivery");
                    }
                    for event in events {
                        match event {
                            NetworkObservation::Transaction(hash) => {
                                rpc.observe_network_transaction(hash)
                            }
                            NetworkObservation::Dag(bytes) => {
                                if rpc.observe_dag_bytes(&bytes).is_err() {
                                    tracing::debug!(target: "rustaxa::validator", event = "dag_observation_rejected",
                                        "Cannot deliver DAG observation");
                                }
                            }
                        }
                    }
                }
                Err(_) if !self.observation_drain_failed.swap(true, Ordering::Relaxed) => {
                    tracing::warn!(target: "rustaxa::validator", event = "network_observations_failed",
                        "Cannot read network observations");
                }
                Err(_) => {}
            }
        }
    }

    /// Joins services after the caller joins consensus. RPC sends queued
    /// notifications before it closes upgraded WebSocket connections.
    pub(crate) fn shutdown(mut self) {
        self.close_websocket_admission();
        if let Some(rpc) = &mut self.rpc {
            rpc.stop_http();
        }
        if let Some(graphql) = &mut self.graphql {
            graphql.stop();
        }
        drop(self.dashboard.take());
        drop(self.metrics.take());
        self.host.stop_and_join();
        self.poll();
        if let Some(rpc) = &mut self.rpc {
            rpc.finish_websocket();
        }
    }
}

fn configured(connections: &[HostConnection]) -> Option<&HostConnection> {
    connections
        .first()
        .filter(|connection| connection.has_http || connection.has_ws)
}
