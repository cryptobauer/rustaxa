//! Maps the selected peer settings to the native TCP and UDP host.

use anyhow::{Context, Result};
use rustaxa_config::{HostBootPeer, HostStartupSettings};
use rustaxa_execution::production_owner::socket_host::{
    ProductionNetworkSettings, ValidatorDiscovery,
};
use rustaxa_network::{
    discovery::DiscoverySeed,
    host::{PressureConfig, SocketSettings},
};
use rustaxa_types::ethereum::NodeId;
use std::{
    collections::HashSet,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    path::Path,
    time::Duration,
};

const QUEUE_PRESSURE_INTERVAL: Duration = Duration::from_secs(5);
const PEER_DISCONNECT_INTERVAL: Duration = Duration::from_secs(5);

/// Converts validated settings for the network host.
pub(super) fn settings(
    host: &HostStartupSettings,
    listen_ip: IpAddr,
    public_observations: bool,
) -> Result<ProductionNetworkSettings<SocketSettings>> {
    let network = &host.network;
    let ddos = &network.ddos;
    let trusted = network
        .priority_nodes
        .iter()
        .map(|id| parse_node_id(id))
        .collect::<Result<HashSet<_>>>()?;
    let seeds = boot_peers(host)
        .map(|peer| {
            let (peer, node) = peer?;
            Ok(DiscoverySeed {
                node,
                address: peer.ip.clone(),
                port: peer.port,
                trusted: trusted.contains(&node),
            })
        })
        .collect::<Result<_>>()?;
    let advertised_ip = if network.public_ip.is_empty() {
        match listen_ip {
            IpAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
            IpAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
        }
    } else {
        network.public_ip.parse().context("Invalid public IP")?
    };

    Ok(ProductionNetworkSettings {
        socket: SocketSettings {
            listen: SocketAddr::new(listen_ip, network.listen_port),
            max_peers: usize::from(network.max_peer_count),
        },
        transaction_interval: Duration::from_millis(network.transaction_interval_ms.into()),
        peer_blacklist_timeout: Duration::from_secs(network.peer_blacklist_timeout.into()),
        disable_peer_blacklist: network.disable_peer_blacklist,
        transaction_cache_size: usize::try_from(host.transactions_pool_size)?,
        chain_id: host.chain_id,
        wallet_secrets: Vec::new(),
        vote_accepting_periods: ddos.vote_accepting_periods,
        vote_accepting_rounds: ddos.vote_accepting_rounds,
        vote_accepting_steps: ddos.vote_accepting_steps,
        sync_level_size: network.sync_level_size.into(),
        pressure: PressureConfig {
            queue_limit: usize::try_from(ddos.max_packets_queue_size)?,
            peer_queue_limit: usize::try_from(ddos.peer_max_packets_queue_size_limit)?,
            peer_time_limit: Duration::from_micros(ddos.peer_max_packets_processing_time_us.into()),
            peer_time_window: Duration::from_millis(ddos.packets_stats_time_period_ms.into()),
            queue_limit_time: QUEUE_PRESSURE_INTERVAL,
            disconnect_interval: PEER_DISCONNECT_INTERVAL,
        },
        discovery: Some(ValidatorDiscovery {
            advertised_ip,
            ideal_peers: usize::from(network.ideal_peer_count),
            seeds,
            trusted,
            persistence: Some(Path::new(&host.data_path).join("net.rust")),
        }),
        public_observations,
        metrics_enabled: !network.prometheus.is_empty(),
    })
}

/// Iterates configured boot peers whose identities are not local wallets.
pub(super) fn boot_peers(
    host: &HostStartupSettings,
) -> impl Iterator<Item = Result<(&HostBootPeer, NodeId)>> {
    host.network.boot_nodes.iter().filter_map(|peer| {
        let node = match parse_node_id(&peer.id) {
            Ok(node) => node,
            Err(error) => return Some(Err(error)),
        };
        let local = host
            .wallets
            .iter()
            .any(|wallet| wallet.node_public_key == node.0.0);
        (!local).then_some(Ok((peer, node)))
    })
}

fn parse_node_id(id: &str) -> Result<NodeId> {
    let mut bytes = [0; 64];
    hex::decode_to_slice(id, &mut bytes).context("Invalid peer identity")?;
    Ok(NodeId::new(bytes))
}
