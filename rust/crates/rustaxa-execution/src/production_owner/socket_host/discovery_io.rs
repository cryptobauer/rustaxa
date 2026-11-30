//! Connects proven UDP endpoints to the validator's authenticated TCP dialer.

use super::*;
use rustaxa_network::discovery::{Discovery, DiscoveryConfig, DiscoveryEndpoint, DiscoveryPeer};
use std::{net::IpAddr, path::PathBuf};

/// Configuration for validator discovery and its initial routes.
pub struct ValidatorDiscovery {
    /// Operator's public IP, or unspecified for endpoint inference.
    pub advertised_ip: IpAddr,
    /// Preferred number of connected peers before dialing optional nodes.
    pub ideal_peers: usize,
    /// Configured boot peers and their trust flags.
    pub seeds: Vec<(DiscoveryPeer, bool)>,
    /// Trusted identities which may also be learned via discovery.
    pub trusted: HashSet<NodeId>,
    /// Optional peer cache bound to this node and chain.
    pub persistence: Option<PathBuf>,
}

pub(super) struct DiscoveryIo {
    service: Discovery,
    ideal_peers: usize,
    required: HashSet<NodeId>,
    dial_at: Instant,
    persistence: Option<PathBuf>,
}

impl DiscoveryIo {
    pub(super) fn bind(
        settings: ValidatorDiscovery,
        address: SocketAddr,
        chain: u64,
        secret: [u8; 32],
    ) -> Result<Self> {
        let (trusted_peers, boot_peers): (Vec<_>, Vec<_>) = settings
            .seeds
            .into_iter()
            .partition(|(_, trusted)| *trusted);
        let mut required = settings.trusted;
        required.extend(
            trusted_peers
                .iter()
                .chain(&boot_peers)
                .map(|(peer, _)| peer.node),
        );
        let mut service = Discovery::bind_with_key(
            DiscoveryConfig {
                bind_addr: address,
                advertised_endpoint: DiscoveryEndpoint {
                    address: settings.advertised_ip,
                    udp_port: address.port(),
                    tcp_port: address.port(),
                },
                chain_id: u32::try_from(chain).context("discovery chain ID exceeds 32 bits")?,
                allow_local_discovery: true,
                max_peers: (trusted_peers.len() + boot_peers.len()).max(1024),
                boot_peers: boot_peers.into_iter().map(|(peer, _)| peer).collect(),
                trusted_peers: trusted_peers.into_iter().map(|(peer, _)| peer).collect(),
            },
            secret,
        )?;
        if let Some(path) = &settings.persistence
            && let Err(error) = service.load_persisted_peers(path)
        {
            eprintln!("Rust discovery cache could not be loaded: {error}");
        }
        Ok(Self {
            service,
            ideal_peers: settings.ideal_peers,
            required,
            dial_at: Instant::now(),
            persistence: settings.persistence,
        })
    }

    pub(super) fn poll(
        &mut self,
        socket: &mut SocketHost,
        active: usize,
        now: Instant,
    ) -> Result<()> {
        self.service.poll()?;
        if now < self.dial_at {
            return Ok(());
        }
        self.dial_at = now + Duration::from_secs(2);
        let mut remaining = self.ideal_peers.saturating_sub(active);
        let peers = self.service.peers().collect::<Vec<_>>();
        for required in [true, false] {
            for peer in peers
                .iter()
                .filter(|peer| self.required.contains(&peer.node) == required)
            {
                if (required || remaining > 0)
                    && socket.dial(peer.node, peer.endpoint.tcp_addr())?
                {
                    remaining = remaining.saturating_sub(1);
                }
            }
        }
        Ok(())
    }

    pub(super) fn nodes(&self) -> Vec<DiscoveryPeer> {
        self.service.peers().collect()
    }

    pub(super) fn save(&self) {
        if let Some(path) = &self.persistence
            && self.service.peers().next().is_some()
            && let Err(error) = self.service.save_persisted_peers(path)
        {
            eprintln!("Rust discovery cache could not be saved: {error}");
        }
    }
}
