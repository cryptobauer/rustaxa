//! Owns the validator's network, public listeners, and observation delivery.

mod network;
mod rpc_config;

use crate::logging::LogWriter;
use anyhow::{Context, Result};
use rustaxa_config::{HostConnection, HostStartupSettings, LogLevel};
use rustaxa_consensus::ConsensusObservationRequest;
use rustaxa_execution::{
    ProductionApplication,
    production_owner::{
        ProductionNodeKeys,
        socket_host::{NetworkObservation, ProductionNetworkHost},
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

/// Keeps the public listeners alive until the daemon stops observation delivery.
pub(crate) struct Services {
    rpc: Option<RpcService>,
    graphql: Option<GraphqlService>,
    metrics: Option<MetricsService>,
    host: Arc<ProductionNetworkHost>,
}

impl Services {
    /// Starts the peer host, metrics, and selected public listeners.
    /// A startup error closes the sockets bound during this call.
    pub(crate) fn start(
        application: &ProductionApplication,
        settings: &HostStartupSettings,
        keys: &Arc<ProductionNodeKeys>,
        version: &Value,
    ) -> Result<Self> {
        let network = &settings.network;
        let address = network.listen_ip.parse::<IpAddr>()?;
        let identity = settings.wallets.first().context("Missing node identity")?;
        let rpc_plugin = settings.plugins.active.iter().any(|plugin| plugin == "RPC");
        let rpc_connection = configured(&network.rpc).filter(|_| rpc_plugin);
        let graphql_connection = configured(&network.graphql).filter(|_| rpc_plugin);
        let host = Arc::new(ProductionNetworkHost::start_with_keys(
            application,
            network::settings(settings, address, rpc_connection.is_some())?,
            Arc::clone(keys),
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
        )?;

        let mut services = Self {
            rpc: None,
            graphql: None,
            metrics,
            host,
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
                    taraxa: rpc_config::taraxa_config(settings, version)?,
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

    /// Reports configured listeners and the peer host's bound TCP port.
    pub(crate) fn log_start(
        &self,
        settings: &HostStartupSettings,
        logger: &LogWriter,
    ) -> Result<()> {
        let identity = settings.wallets.first().context("Missing node identity")?;
        for peer in network::boot_peers(settings) {
            let (peer, _) = peer?;
            logger.write(
                LogLevel::Info,
                "NETWORK",
                format_args!("Adding boot node:{}:{}", peer.ip, peer.port),
            )?;
        }
        let rpc = self
            .rpc
            .as_ref()
            .and_then(|_| configured(&settings.network.rpc));
        let graphql = self
            .graphql
            .as_ref()
            .and_then(|_| configured(&settings.network.graphql));
        for connection in rpc
            .into_iter()
            .chain(graphql)
            .filter(|connection| connection.has_http)
        {
            logger.write(
                LogLevel::Silent,
                "HTTP",
                format_args!(
                    "Taraxa HttpServer started at port: {}",
                    connection.http_port
                ),
            )?;
        }
        logger.write(
            LogLevel::Info,
            "NETWORK",
            format_args!(
                "Started node {}, listening on port {}",
                hex::encode(identity.node_public_key),
                self.host.address().port(),
            ),
        )
    }

    /// Queues a validated commit from the consensus callback without a storage read.
    pub(crate) fn publish_commit(&self, request: &ConsensusObservationRequest) {
        if request.kind == 4
            && let Some(metrics) = &self.metrics
        {
            metrics.observe_finalization(request.period, request.hash);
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

    /// Delivers RPC events, network observations, and HTTP logs on the daemon tick.
    /// Reports a failed network drain through the warning channel.
    pub(crate) fn poll(&self, logger: &LogWriter) -> Result<()> {
        if let Some(rpc) = &self.rpc {
            rpc.drain_observations();
            match self.host.take_observations() {
                Ok(events) => {
                    for event in events {
                        match event {
                            NetworkObservation::Transaction(hash) => {
                                rpc.observe_network_transaction(hash)
                            }
                            NetworkObservation::Dag(bytes) => {
                                if let Err(error) = rpc.observe_dag_bytes(&bytes) {
                                    logger.write(
                                        LogLevel::Warning,
                                        "NETWORK",
                                        format_args!("Unable to publish DAG observation: {error}"),
                                    )?;
                                }
                            }
                        }
                    }
                }
                Err(error) => logger.write(
                    LogLevel::Warning,
                    "NETWORK",
                    format_args!("Unable to read network observations: {error}"),
                )?,
            }
        }
        let logs = self
            .rpc
            .iter()
            .flat_map(RpcService::take_http_logs)
            .chain(self.graphql.iter().flat_map(GraphqlService::take_http_logs));
        for (is_error, message) in logs {
            let level = if is_error {
                LogLevel::Error
            } else {
                LogLevel::Debug
            };
            logger.write(level, "HTTP", message)?;
        }
        Ok(())
    }

    /// Joins HTTP and network workers before draining their final records.
    /// The caller must join consensus first. RPC lets upgraded WebSocket
    /// sessions send queued notifications before closing their connections.
    pub(crate) fn shutdown(mut self, logger: &LogWriter) -> Result<()> {
        self.close_websocket_admission();
        if let Some(rpc) = &mut self.rpc {
            rpc.stop_http();
        }
        if let Some(graphql) = &mut self.graphql {
            graphql.stop();
        }
        drop(self.metrics.take());
        self.host.stop_and_join();
        let drained = self.poll(logger);
        if let Some(rpc) = &mut self.rpc {
            rpc.finish_websocket();
        }
        drained
    }
}

fn configured(connections: &[HostConnection]) -> Option<&HostConnection> {
    connections
        .first()
        .filter(|connection| connection.has_http || connection.has_ws)
}
