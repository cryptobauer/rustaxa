//! Bind validated native configuration to a qualified Rust application.
use anyhow::Result;
use std::sync::{Arc, Mutex};

use rustaxa_execution::production_owner::socket_host::{
    NetworkObservation, ProductionNetworkHost, ProductionNetworkSettings, ValidatorDiscovery,
};
use rustaxa_execution::ProductionApplication;
use rustaxa_network::host::{HostConfig, PressureConfig};
use rustaxa_public_api::metrics_service::MetricsService;
use rustaxa_types::ethereum::NodeId;

use crate::dag_transaction_service::{ApplicationBackend, BridgeConsensusApplication};

#[cfg(feature = "production_integration_test")]
fn production_fixture_disk_step(
    source: cxx::UniquePtr<rustaxa_config::NativeSelectedProductionConfig>,
    foreign_source: cxx::UniquePtr<rustaxa_config::NativeSelectedProductionConfig>,
    request: ffi::AppFixtureDiskRequest,
) -> Result<ffi::AppFixtureDiskReport> {
    use ffi::AppFixtureDiskStep;
    use rustaxa_execution::production_owner::publication_tests::*;
    let selected = rustaxa_config::bind_selected_production_config(source)?;
    anyhow::ensure!(
        request.step == AppFixtureDiskStep::CheckPublication || foreign_source.is_null(),
        "PRODUCTION_FIXTURE_UNEXPECTED_FOREIGN_SOURCE"
    );
    let mut report = ffi::AppFixtureDiskReport {
        message: String::new(),
        transactions: Vec::new(),
    };
    match request.step {
        AppFixtureDiskStep::DescribeSelectedConfig => {
            report.message = format!("{:#?}", selected.bootstrap());
        }
        AppFixtureDiskStep::Prepare | AppFixtureDiskStep::PrepareUnreadablePillarVotes => {
            report.message =
                rustaxa_consensus::production_bootstrap::prepare_disposable_native_fixture(
                    &selected,
                )?;
            if request.step == AppFixtureDiskStep::PrepareUnreadablePillarVotes {
                let path = std::path::PathBuf::from(&selected.bootstrap().storage_path);
                let storage = rustaxa_storage::Storage::new(rustaxa_storage::Config::new(path))?;
                // A period record must be an RLP list. Preserve the local-read error case
                // independently from the valid request for a period with no stored votes.
                storage.period().write(11, &[0x80])?;
            }
        }
        AppFixtureDiskStep::SeedPredecessor => seed_app_predecessor(
            *selected,
            request.secret,
            request.vrf_secret,
            request.stop != 0,
        )?,
        AppFixtureDiskStep::InterruptPublication => {
            report.transactions = interrupt_app_publication(
                *selected,
                request.secret,
                request.vrf_secret,
                request.stop,
            )?
            .into_iter()
            .map(|rlp| ffi::AppFixtureTransaction { rlp })
            .collect();
        }
        AppFixtureDiskStep::CheckRestartImages => {
            check_app_restart_images(&selected, request.after_restart)?
        }
        AppFixtureDiskStep::CheckPublication => {
            let foreign = if foreign_source.is_null() {
                None
            } else {
                Some(*rustaxa_config::bind_selected_production_config(
                    foreign_source,
                )?)
            };
            report.message = run_publication_fixture_checks(
                *selected,
                foreign,
                request.secret,
                request.vrf_secret,
                request.stop,
            )?;
        }
        _ => anyhow::bail!("PRODUCTION_FIXTURE_DISK_STEP_INVALID"),
    }
    Ok(report)
}

#[cfg(feature = "production_integration_test")]
fn production_fixture_live_step(
    application: &BridgeConsensusApplication,
    source: cxx::UniquePtr<rustaxa_config::NativeSelectedProductionConfig>,
    request: ffi::AppFixtureLiveRequest,
) -> Result<String> {
    use ffi::AppFixtureLiveStep;
    use rustaxa_execution::production_owner::publication_tests::*;
    let selected = rustaxa_config::bind_selected_production_config(source)?;
    let owner = application.0.production()?;
    match request.step {
        AppFixtureLiveStep::CheckFixture => {
            rustaxa_execution::production_owner::integration_tests::run_native_fixture_checks(
                owner,
                &selected,
                request.secret,
                request.vrf_secret,
            )
        }
        AppFixtureLiveStep::CheckInterruptedRecovery => {
            check_app_interrupted_recovery(owner, &selected, request.second_open)?;
            Ok(String::new())
        }
        AppFixtureLiveStep::RetainCertificate | AppFixtureLiveStep::RetainNextVotes => {
            let transactions: Vec<_> = request.transactions.into_iter().map(|tx| tx.rlp).collect();
            retain_app_certificate(
                owner,
                &selected,
                &transactions,
                request.vrf_secret,
                request.step == AppFixtureLiveStep::RetainNextVotes,
                request.second_open,
            )?;
            Ok(String::new())
        }
        AppFixtureLiveStep::CheckReproposal | AppFixtureLiveStep::CheckScheduledPillarVote => {
            let found = if request.step == AppFixtureLiveStep::CheckReproposal {
                check_app_reproposal(owner)?
            } else {
                check_app_scheduled_pillar_vote(owner)?
            };
            Ok(if found { "verified" } else { "" }.into())
        }
        _ => anyhow::bail!("PRODUCTION_FIXTURE_LIVE_STEP_INVALID"),
    }
}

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
        drop(self.metrics.lock().expect("metrics lifetime").take());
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

    fn report_request(&self, request: &[u8], ip: &[u8], websocket: bool, elapsed_us: u64) {
        if let Some(metrics) = self.metrics.lock().expect("metrics lifetime").as_ref() {
            metrics.report_request(request, ip, websocket, elapsed_us);
        }
    }

    pub(crate) fn observe_finalization(&self, number: u64, hash: [u8; 32]) {
        if let Some(metrics) = self.metrics.lock().expect("metrics lifetime").as_ref() {
            metrics.observe_finalization(number, hash);
        }
    }

    fn take_observations(&self) -> Result<Vec<ffi::ProductionNetworkObservation>> {
        Ok(self
            .host
            .take_observations()?
            .into_iter()
            .map(|event| match event {
                NetworkObservation::Transaction(hash) => ffi::ProductionNetworkObservation {
                    transaction_hash: hash,
                    committed_block_rlp: Vec::new(),
                },
                NetworkObservation::Dag(committed_block_rlp) => ffi::ProductionNetworkObservation {
                    transaction_hash: [0; 32],
                    committed_block_rlp,
                },
            })
            .collect())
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
    Ok(Box::new(BridgeProductionNetwork {
        host,
        metrics: Mutex::new(metrics),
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

    struct ProductionNetworkObservation {
        transaction_hash: [u8; 32],
        committed_block_rlp: Vec<u8>,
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
        fn report_request(
            self: &BridgeProductionNetwork,
            request: &[u8],
            ip: &[u8],
            websocket: bool,
            elapsed_us: u64,
        );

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
