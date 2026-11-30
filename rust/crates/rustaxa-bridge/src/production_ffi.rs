//! Bind validated native configuration to a qualified Rust application.
use anyhow::Result;
use rustaxa_execution::production_owner::socket_host::{
    NetworkObservation, NetworkPeerStatus, ProductionNetworkHost, ProductionNetworkSettings,
    ValidatorDiscovery,
};
use rustaxa_execution::{ProductionApplication, ProductionBootstrapConfig};
use rustaxa_network::host::{HostConfig, PressureConfig};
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
    let (selected, concrete_path, keys) = startup.into_parts();
    Ok(Box::new(BridgeConsensusApplication(
        ApplicationBackend::Production(ProductionApplication::open(
            ProductionBootstrapConfig {
                selected: std::sync::Arc::from(selected),
                concrete_path,
            },
            keys.iter().map(|key| key.as_slice()),
        )?),
    )))
}

/// Bound TCP host lifetime. The bridge exposes startup and scalar state only.
pub struct BridgeProductionNetwork(ProductionNetworkHost);

impl BridgeProductionNetwork {
    pub(crate) fn host(&self) -> &ProductionNetworkHost {
        &self.0
    }

    fn listen_port(&self) -> u16 {
        self.0.address().port()
    }

    fn ready_peers(&self) -> usize {
        self.0.ready_peers()
    }

    fn is_running(&self) -> bool {
        self.0.is_running()
    }

    fn request_stop(&self) {
        self.0.request_stop();
    }

    fn stop_and_join(&self) {
        self.0.stop_and_join();
    }

    fn queued_packets(&self) -> Result<usize> {
        self.0.queued_packets()
    }

    fn syncing(&self) -> Result<bool> {
        Ok(self.0.sync_status()?.active)
    }

    fn sync_time_seconds(&self) -> Result<u64> {
        Ok(self.0.sync_status()?.elapsed_ms / 1000)
    }

    fn sync_peer_id(&self) -> Result<[u8; 64]> {
        let sync = self.0.sync_status()?;
        Ok(if sync.active && sync.has_peer {
            sync.peer_id
        } else {
            [0; 64]
        })
    }

    fn nodes(&self) -> Result<Vec<ffi::ProductionDiscoveredNode>> {
        Ok(self
            .0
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

    fn peers(&self) -> Result<Vec<ffi::ProductionNetworkPeer>> {
        Ok(self.0.peers()?.into_iter().map(network_peer).collect())
    }

    fn take_observations(&self) -> Result<Vec<ffi::ProductionNetworkObservation>> {
        Ok(self
            .0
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

    fn best_peer(&self) -> Result<ffi::ProductionNetworkPeer> {
        Ok(self.0.best_peer()?.map_or_else(
            || ffi::ProductionNetworkPeer {
                peer_id: [0; 64],
                session_id: 0,
                lane: 0,
                address: String::new(),
                chain_size: 0,
                dag_level: 0,
                round: 0,
                syncing: false,
            },
            network_peer,
        ))
    }

    fn request_pillar_votes(&self, period: u64, hash: [u8; 32]) -> Result<()> {
        self.0.request_pillar_votes(period, hash)
    }
}

fn network_peer(status: NetworkPeerStatus) -> ffi::ProductionNetworkPeer {
    ffi::ProductionNetworkPeer {
        peer_id: status.peer.node.0 .0,
        session_id: status.peer.session.0,
        lane: status.lane,
        address: status.address.to_string(),
        chain_size: status.chain_size,
        dag_level: status.dag_level,
        round: status.round,
        syncing: status.syncing,
    }
}

fn start_production_network(
    application: &BridgeConsensusApplication,
    settings: ffi::ProductionNetworkStartup,
) -> Result<Box<BridgeProductionNetwork>> {
    use std::{net::SocketAddr, time::Duration};
    let owner = application.0.production()?;
    let listen_ip = settings.listen_ip.parse()?;
    let discovery = if settings.discovery_enabled {
        Some(validator_discovery(&settings, listen_ip)?)
    } else {
        None
    };
    Ok(Box::new(BridgeProductionNetwork(
        ProductionNetworkHost::start(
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
        )?,
    )))
}

fn validator_discovery(
    settings: &ffi::ProductionNetworkStartup,
    listen_ip: std::net::IpAddr,
) -> Result<ValidatorDiscovery> {
    use rustaxa_network::discovery::{DiscoveryEndpoint, DiscoveryPeer};
    use std::net::ToSocketAddrs;
    let advertised_ip = if settings.advertised_ip.is_empty() {
        if listen_ip.is_ipv4() {
            std::net::Ipv4Addr::UNSPECIFIED.into()
        } else {
            std::net::Ipv6Addr::UNSPECIFIED.into()
        }
    } else {
        settings.advertised_ip.parse()?
    };
    let mut seeds = Vec::new();
    for seed in &settings.boot_peers {
        match (seed.address.as_str(), seed.port).to_socket_addrs() {
            Ok(addresses) => {
                if let Some(address) = addresses
                    .into_iter()
                    .find(|address| address.is_ipv4() == listen_ip.is_ipv4())
                {
                    seeds.push((
                        DiscoveryPeer {
                            node: NodeId::new(seed.peer_id),
                            endpoint: DiscoveryEndpoint {
                                address: address.ip(),
                                udp_port: seed.port,
                                tcp_port: seed.port,
                            },
                        },
                        seed.trusted,
                    ));
                }
            }
            Err(error) => eprintln!("Unable to resolve boot peer {}: {error}", seed.address),
        }
    }
    Ok(ValidatorDiscovery {
        advertised_ip,
        ideal_peers: usize::from(settings.ideal_peer_count),
        seeds,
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

    struct ProductionNetworkPeer {
        peer_id: [u8; 64],
        session_id: u64,
        lane: u32,
        address: String,
        chain_size: u64,
        dag_level: u64,
        round: u64,
        syncing: bool,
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
        fn sync_peer_id(self: &BridgeProductionNetwork) -> Result<[u8; 64]>;
        fn nodes(self: &BridgeProductionNetwork) -> Result<Vec<ProductionDiscoveredNode>>;
        fn peers(self: &BridgeProductionNetwork) -> Result<Vec<ProductionNetworkPeer>>;
        fn take_observations(
            self: &BridgeProductionNetwork,
        ) -> Result<Vec<ProductionNetworkObservation>>;
        fn best_peer(self: &BridgeProductionNetwork) -> Result<ProductionNetworkPeer>;
        fn request_pillar_votes(
            self: &BridgeProductionNetwork,
            period: u64,
            hash: [u8; 32],
        ) -> Result<()>;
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
