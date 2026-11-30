//! Bind validated native configuration to a qualified Rust application.
use anyhow::Result;
use rustaxa_execution::production_owner::socket_host::{
    NetworkObservation, ProductionNetworkHost, ProductionNetworkSettings, ValidatorDiscovery,
};
use rustaxa_execution::ProductionApplication;
use rustaxa_network::host::{HostConfig, PressureConfig};
use rustaxa_public_api::rpc_service::RpcService;
use rustaxa_public_api::{graphql_service::GraphqlService, metrics_service::MetricsService};
use rustaxa_types::ethereum::NodeId;
use std::sync::{Arc, Mutex};

use crate::dag_transaction_service::{ApplicationBackend, BridgeConsensusApplication};

#[cfg(feature = "production_integration_test")]
mod fixtures;
#[cfg(feature = "production_integration_test")]
use fixtures::{production_fixture_disk_step, production_fixture_live_step};

fn create_production_application(
    startup: Box<rustaxa_config::ProductionStartup>,
) -> Result<Box<BridgeConsensusApplication>> {
    let owner = ProductionApplication::open_startup(*startup)?;
    Ok(Box::new(BridgeConsensusApplication(
        ApplicationBackend::Production(owner),
    )))
}

/// Bound TCP host lifetime. The bridge exposes startup and scalar state only.
pub struct BridgeProductionNetwork {
    host: Arc<ProductionNetworkHost>,
    metrics: Mutex<Option<MetricsService>>,
    rpc: Mutex<Option<Arc<RpcService>>>,
    graphql: Mutex<Option<GraphqlService>>,
}

impl BridgeProductionNetwork {
    pub(crate) fn host(&self) -> &ProductionNetworkHost {
        &self.host
    }

    fn listen_port(&self) -> u16 {
        self.host.address().port()
    }

    fn ready_peers(&self) -> usize {
        self.host.ready_peers()
    }

    fn is_running(&self) -> bool {
        self.host.is_running()
    }

    fn request_stop(&self) {
        let rpc = self.rpc.lock().expect("RPC lifetime").take();
        let metrics = self.metrics.lock().expect("metrics lifetime").take();
        let graphql = self.graphql.lock().expect("GraphQL lifetime").take();
        drop((rpc, graphql, metrics));
        self.host.request_stop();
    }

    fn stop_and_join(&self) {
        self.request_stop();
        self.host.stop_and_join();
    }

    fn queued_packets(&self) -> Result<usize> {
        self.host.queued_packets()
    }

    fn syncing(&self) -> Result<bool> {
        Ok(self.host.sync_status()?.active)
    }

    fn sync_time_seconds(&self) -> Result<u64> {
        Ok(self.host.sync_status()?.elapsed_ms / 1000)
    }

    fn nodes(&self) -> Result<Vec<ffi::ProductionDiscoveredNode>> {
        Ok(self
            .host
            .nodes()?
            .into_iter()
            .map(|peer| ffi::ProductionDiscoveredNode {
                peer_id: peer.node.0 .0,
                address: peer.endpoint.address.to_string(),
                udp_port: peer.endpoint.udp_port,
                tcp_port: peer.endpoint.tcp_port,
            })
            .collect())
    }

    fn network_status_json(&self) -> Result<String> {
        Ok(rustaxa_public_api::network_status::network_status(Some(&self.host))?.to_string())
    }

    pub(crate) fn observe_commit(&self, kind: u8, number: u64, hash: [u8; 32], bytes: &[u8]) {
        if kind == 4 {
            if let Some(metrics) = self.metrics.lock().expect("metrics lifetime").as_ref() {
                metrics.observe_finalization(number, hash);
            }
        }
        if let Some(rpc) = self.rpc.lock().expect("RPC lifetime").as_ref() {
            rpc.queue_observation(kind, number, hash, bytes);
        }
    }

    fn take_observations(&self) -> Result<Vec<ffi::ProductionNetworkObservation>> {
        let rpc = self.rpc.lock().expect("RPC lifetime").clone();
        if let Some(rpc) = rpc.as_ref() {
            rpc.drain_observations();
        }
        let mut observations: Vec<_> = self
            .host
            .take_observations()?
            .into_iter()
            .map(|event| {
                let (transaction_hash, committed_block_rlp) = match event {
                    NetworkObservation::Transaction(hash) => {
                        if let Some(rpc) = rpc.as_ref() {
                            rpc.observe_network_transaction(hash);
                        }
                        (hash, Vec::new())
                    }
                    NetworkObservation::Dag(bytes) => {
                        if let Some(rpc) = rpc.as_ref() {
                            if let Err(error) = rpc.observe_dag_bytes(&bytes) {
                                eprintln!("DAG observation: {error}");
                            }
                        }
                        ([0; 32], bytes)
                    }
                };
                ffi::ProductionNetworkObservation {
                    transaction_hash,
                    committed_block_rlp,
                    ..Default::default()
                }
            })
            .collect();
        let graphql = self.graphql.lock().expect("GraphQL lifetime");
        let logs = rpc
            .iter()
            .flat_map(|rpc| rpc.take_http_logs())
            .chain(graphql.iter().flat_map(GraphqlService::take_http_logs));
        observations.extend(
            logs.map(|(http_error, http_log)| ffi::ProductionNetworkObservation {
                http_log,
                http_error,
                ..Default::default()
            }),
        );
        Ok(observations)
    }

    fn best_peer_chain_size(&self, height: &mut u64) -> Result<bool> {
        let peer = self.host.best_peer()?;
        *height = peer.as_ref().map_or(0, |peer| peer.chain_size);
        Ok(peer.is_some())
    }
}

fn start_production_network(
    application: &BridgeConsensusApplication,
    mut settings: ffi::ProductionNetworkStartup,
) -> Result<Box<BridgeProductionNetwork>> {
    use std::{net::SocketAddr, time::Duration};
    let owner = application.0.production()?;
    let listen_ip = settings.listen_ip.parse()?;
    let discovery = if settings.discovery_enabled {
        Some(validator_discovery(&mut settings, listen_ip)?)
    } else {
        None
    };
    let host = Arc::new(ProductionNetworkHost::start(
        owner,
        ProductionNetworkSettings {
            socket: HostConfig {
                listen: SocketAddr::new(listen_ip, settings.listen_port),
                secret: settings.secret,
                max_peers: usize::from(settings.max_peers),
            },
            transaction_interval: Duration::from_millis(u64::from(
                settings.transaction_interval_ms,
            )),
            peer_blacklist_timeout: Duration::from_secs(u64::from(
                settings.peer_blacklist_timeout_sec,
            )),
            disable_peer_blacklist: settings.disable_peer_blacklist,
            transaction_cache_size: settings.transaction_cache_size as usize,
            chain_id: settings.chain_id,
            wallet_secrets: settings
                .wallets
                .into_iter()
                .map(|wallet| zeroize::Zeroizing::new(wallet.secret))
                .collect(),
            vote_accepting_periods: settings.vote_accepting_periods,
            vote_accepting_rounds: settings.vote_accepting_rounds,
            vote_accepting_steps: settings.vote_accepting_steps,
            sync_level_size: settings.sync_level_size,
            pressure: PressureConfig {
                queue_limit: usize::try_from(settings.queue_limit)?,
                peer_queue_limit: usize::try_from(settings.peer_queue_limit)?,
                peer_time_limit: Duration::from_micros(settings.peer_time_limit_us),
                peer_time_window: Duration::from_millis(settings.peer_time_window_ms),
                queue_limit_time: Duration::from_millis(settings.queue_limit_time_ms),
                disconnect_interval: Duration::from_millis(settings.disconnect_interval_ms),
            },
            discovery,
            public_observations: settings.public_observations,
        },
    )?);
    let metrics = MetricsService::bind_configured(
        settings.metrics_enabled.then_some((
            &settings.metrics_address,
            settings.metrics_port,
            settings.metrics_interval_ms,
        )),
        owner,
        &host,
    )?;
    let rpc = if settings.rpc_settings.is_empty() {
        None
    } else {
        let rpc = serde_json::from_str(&settings.rpc_settings)?;
        Some(RpcService::start(
            rpc,
            owner,
            &host,
            metrics.as_ref().map(MetricsService::registry),
        )?)
    };
    let graphql = GraphqlService::bind_configured(
        &settings.graphql_settings,
        owner,
        &host,
        metrics.as_ref().map(MetricsService::registry),
    )?;
    Ok(Box::new(BridgeProductionNetwork {
        host,
        metrics: Mutex::new(metrics),
        rpc: Mutex::new(rpc.map(Arc::new)),
        graphql: Mutex::new(graphql),
    }))
}

fn validator_discovery(
    settings: &mut ffi::ProductionNetworkStartup,
    listen_ip: std::net::IpAddr,
) -> Result<ValidatorDiscovery> {
    use rustaxa_network::discovery::DiscoverySeed;
    let advertised_ip = if settings.advertised_ip.is_empty() {
        if listen_ip.is_ipv4() {
            std::net::Ipv4Addr::UNSPECIFIED.into()
        } else {
            std::net::Ipv6Addr::UNSPECIFIED.into()
        }
    } else {
        settings.advertised_ip.parse()?
    };
    Ok(ValidatorDiscovery {
        advertised_ip,
        ideal_peers: usize::from(settings.ideal_peer_count),
        seeds: settings
            .boot_peers
            .drain(..)
            .map(|seed| DiscoverySeed {
                node: NodeId::new(seed.peer_id),
                address: seed.address,
                port: seed.port,
                trusted: seed.trusted,
            })
            .collect(),
        trusted: settings
            .trusted_nodes
            .iter()
            .map(|node| NodeId::new(node.peer_id))
            .collect(),
        persistence: if settings.network_file.is_empty() {
            None
        } else {
            let mut path = std::ffi::OsString::from(&settings.network_file);
            path.push(".rust");
            Some(path.into())
        },
    })
}

#[cxx::bridge(namespace = "rustaxa")]
mod ffi {
    struct ProductionNetworkStartup {
        listen_ip: String,
        listen_port: u16,
        secret: [u8; 32],
        max_peers: u16,
        transaction_interval_ms: u16,
        peer_blacklist_timeout_sec: u16,
        disable_peer_blacklist: bool,
        transaction_cache_size: u32,
        chain_id: u64,
        wallets: Vec<ProductionNetworkKey>,
        vote_accepting_periods: u64,
        vote_accepting_rounds: u64,
        vote_accepting_steps: u64,
        sync_level_size: u64,
        queue_limit: u64,
        peer_queue_limit: u64,
        peer_time_limit_us: u64,
        peer_time_window_ms: u64,
        queue_limit_time_ms: u64,
        disconnect_interval_ms: u64,
        discovery_enabled: bool,
        public_observations: bool,
        advertised_ip: String,
        ideal_peer_count: u16,
        boot_peers: Vec<ProductionNetworkSeed>,
        trusted_nodes: Vec<ProductionNetworkNodeId>,
        network_file: String,
        metrics_enabled: bool,
        metrics_address: String,
        metrics_port: u16,
        metrics_interval_ms: u16,
        rpc_settings: String,
        graphql_settings: String,
    }

    struct ProductionNetworkKey {
        secret: [u8; 32],
    }

    struct ProductionNetworkSeed {
        peer_id: [u8; 64],
        address: String,
        port: u16,
        trusted: bool,
    }

    struct ProductionNetworkNodeId {
        peer_id: [u8; 64],
    }

    struct ProductionDiscoveredNode {
        peer_id: [u8; 64],
        address: String,
        udp_port: u16,
        tcp_port: u16,
    }

    #[derive(Default)]
    struct ProductionNetworkObservation {
        transaction_hash: [u8; 32],
        committed_block_rlp: Vec<u8>,
        http_log: String,
        http_error: bool,
    }

    #[cfg(feature = "production_integration_test")]
    struct AppFixtureTransaction {
        rlp: Vec<u8>,
    }

    #[cfg(feature = "production_integration_test")]
    enum AppFixtureDiskStep {
        Prepare,
        SeedPredecessor,
        InterruptPublication,
        CheckRestartImages,
        CheckPublication,
        PrepareUnreadablePillarVotes,
        DescribeSelectedConfig,
    }
    #[cfg(feature = "production_integration_test")]
    struct AppFixtureDiskRequest {
        step: AppFixtureDiskStep,
        secret: [u8; 32],
        vrf_secret: [u8; 64],
        stop: u8,
        after_restart: bool,
    }
    #[cfg(feature = "production_integration_test")]
    struct AppFixtureDiskReport {
        message: String,
        transactions: Vec<AppFixtureTransaction>,
    }
    #[cfg(feature = "production_integration_test")]
    enum AppFixtureLiveStep {
        CheckFixture,
        CheckInterruptedRecovery,
        RetainCertificate,
        RetainNextVotes,
        CheckReproposal,
        CheckScheduledPillarVote,
    }
    #[cfg(feature = "production_integration_test")]
    struct AppFixtureLiveRequest {
        step: AppFixtureLiveStep,
        secret: [u8; 32],
        vrf_secret: [u8; 64],
        second_open: bool,
        transactions: Vec<AppFixtureTransaction>,
    }

    unsafe extern "C++" {
        include!("rustaxa-config/src/lib.rs.h");
        #[cfg(feature = "production_integration_test")]
        type NativeSelectedProductionConfig = rustaxa_config::NativeSelectedProductionConfig;
        type ProductionStartup = rustaxa_config::ProductionStartup;
        include!("rustaxa-bridge/src/ffi.rs.h");
        type BridgeConsensusApplication =
            crate::dag_transaction_service::BridgeConsensusApplication;
    }
    extern "Rust" {
        type BridgeProductionNetwork;
        fn start_production_network(
            application: &BridgeConsensusApplication,
            settings: ProductionNetworkStartup,
        ) -> Result<Box<BridgeProductionNetwork>>;
        fn listen_port(self: &BridgeProductionNetwork) -> u16;
        fn ready_peers(self: &BridgeProductionNetwork) -> usize;
        fn is_running(self: &BridgeProductionNetwork) -> bool;
        fn request_stop(self: &BridgeProductionNetwork);
        fn stop_and_join(self: &BridgeProductionNetwork);
        fn queued_packets(self: &BridgeProductionNetwork) -> Result<usize>;
        fn syncing(self: &BridgeProductionNetwork) -> Result<bool>;
        fn sync_time_seconds(self: &BridgeProductionNetwork) -> Result<u64>;
        fn nodes(self: &BridgeProductionNetwork) -> Result<Vec<ProductionDiscoveredNode>>;
        fn network_status_json(self: &BridgeProductionNetwork) -> Result<String>;
        fn take_observations(
            self: &BridgeProductionNetwork,
        ) -> Result<Vec<ProductionNetworkObservation>>;
        fn best_peer_chain_size(self: &BridgeProductionNetwork, height: &mut u64) -> Result<bool>;
        #[cfg(feature = "production_integration_test")]
        fn production_fixture_disk_step(
            source: UniquePtr<NativeSelectedProductionConfig>,
            foreign_source: UniquePtr<NativeSelectedProductionConfig>,
            request: AppFixtureDiskRequest,
        ) -> Result<AppFixtureDiskReport>;
        #[cfg(feature = "production_integration_test")]
        fn production_fixture_live_step(
            application: &BridgeConsensusApplication,
            source: UniquePtr<NativeSelectedProductionConfig>,
            request: AppFixtureLiveRequest,
        ) -> Result<String>;
        fn create_production_application(
            startup: Box<ProductionStartup>,
        ) -> Result<Box<BridgeConsensusApplication>>;
    }
}
