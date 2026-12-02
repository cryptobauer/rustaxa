//! Connects proven UDP endpoints to the validator's authenticated TCP dialer.

use super::*;
use rustaxa_network::discovery::{
    Discovery, DiscoveryConfig, DiscoveryEndpoint, DiscoveryPeer, DiscoverySeed,
};
use std::{net::IpAddr, path::PathBuf};

/// Configuration for validator discovery and its initial routes.
pub struct ValidatorDiscovery {
    /// Operator's public IP, or unspecified for endpoint inference.
    pub advertised_ip: IpAddr,
    /// Preferred number of connected peers before dialing optional nodes.
    pub ideal_peers: usize,
    /// Configured boot peers, including names that may resolve after startup.
    pub seeds: Vec<DiscoverySeed>,
    /// Trusted identities which may also be learned via discovery.
    pub trusted: HashSet<NodeId>,
    /// Optional peer cache bound to this node and chain.
    pub persistence: Option<PathBuf>,
}

pub(super) struct DiscoveryIo {
    service: Discovery,
    ideal_peers: usize,
    required: HashSet<NodeId>,
    expects_peers_at_start: bool,
    dial_at: Instant,
    persistence: Option<PathBuf>,
}

impl DiscoveryIo {
    pub(super) fn bind(
        settings: ValidatorDiscovery,
        address: SocketAddr,
        chain: u64,
        secret: &[u8; 32],
    ) -> Result<Self> {
        let mut required = settings.trusted;
        required.extend(settings.seeds.iter().map(|seed| seed.node));
        let mut service = Discovery::bind_with_key_bytes(
            DiscoveryConfig {
                bind_addr: address,
                advertised_endpoint: DiscoveryEndpoint {
                    address: settings.advertised_ip,
                    udp_port: address.port(),
                    tcp_port: address.port(),
                },
                chain_id: u32::try_from(chain).context("discovery chain ID exceeds 32 bits")?,
                allow_local_discovery: true,
                max_peers: settings.seeds.len().max(1024),
                boot_peers: Vec::new(),
                trusted_peers: Vec::new(),
            },
            secret,
        )?
        .with_seed_resolution(settings.seeds, true)?;
        let mut expects_peers_at_start = required.iter().any(|node| *node != service.node_id());
        if let Some(path) = &settings.persistence {
            match service.load_persisted_peers(path) {
                Ok(loaded) => expects_peers_at_start |= settings.ideal_peers > 0 && loaded > 0,
                Err(error) => {
                    tracing::warn!(target: "rustaxa::network", event = "peer_cache_load_failed",
                    error = %error, "Could not load discovery cache")
                }
            }
        }
        Ok(Self {
            service,
            ideal_peers: settings.ideal_peers,
            required,
            expects_peers_at_start,
            dial_at: Instant::now(),
            persistence: settings.persistence,
        })
    }

    pub(super) fn expects_peers(&self) -> bool {
        self.expects_peers_at_start
    }

    pub(super) fn address(&self) -> SocketAddr {
        self.service.local_addr()
    }

    pub(super) fn poll(
        &mut self,
        socket: &mut SocketHost,
        peer_log: &mut diagnostics::PeerLog,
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
                if required || remaining > 0 {
                    peer_log.expect_peer();
                    if socket.dial(peer.node, peer.endpoint.tcp_addr())? {
                        remaining = remaining.saturating_sub(1);
                    }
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
            tracing::warn!(target: "rustaxa::network", event = "peer_cache_save_failed",
                error = %error, "Could not save discovery cache");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::production_owner::test_capture::events;
    use std::net::Ipv4Addr;

    fn config(boot_peers: Vec<DiscoveryPeer>) -> DiscoveryConfig {
        DiscoveryConfig {
            bind_addr: (Ipv4Addr::LOCALHOST, 0).into(),
            advertised_endpoint: DiscoveryEndpoint {
                address: Ipv4Addr::LOCALHOST.into(),
                udp_port: 0,
                tcp_port: 31000,
            },
            chain_id: 42,
            allow_local_discovery: true,
            max_peers: 8,
            boot_peers,
            trusted_peers: Vec::new(),
        }
    }

    #[test]
    fn startup_warning_uses_the_restored_discovery_cache() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("peers");
        let mut remote = Discovery::bind_with_key(config(vec![]), [2; 32]).unwrap();
        let seed = DiscoveryPeer {
            node: remote.node_id(),
            endpoint: remote.advertised_endpoint(),
        };
        let mut original = Discovery::bind_with_key(config(vec![seed]), [1; 32]).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while original.peers().next().is_none() {
            original.poll().unwrap();
            remote.poll().unwrap();
            assert!(Instant::now() < deadline, "discovery proof timed out");
            thread::sleep(Duration::from_millis(5));
        }
        original.save_persisted_peers(&path).unwrap();
        let address = original.local_addr();
        drop(original);
        drop(remote);

        for (ideal_peers, key, expected) in [(1, 1, true), (0, 1, false), (1, 3, false)] {
            let settings = ValidatorDiscovery {
                advertised_ip: Ipv4Addr::LOCALHOST.into(),
                ideal_peers,
                seeds: vec![],
                trusted: HashSet::new(),
                persistence: Some(path.clone()),
            };
            let restarted = DiscoveryIo::bind(settings, address, 42, &[key; 32]).unwrap();
            assert!(
                restarted.nodes().is_empty(),
                "cached routes need a new proof"
            );
            let start = Instant::now();
            let mut log = diagnostics::PeerLog::new(start, restarted.expects_peers());
            let records = events(|| {
                for seconds in [31, 32] {
                    log.observe(0, start + Duration::from_secs(seconds), || {
                        Some(Default::default())
                    });
                }
            });
            assert_eq!(records.len(), usize::from(expected));
            if expected {
                assert_eq!(
                    records[0].fields["event"],
                    crate::production_owner::test_capture::Value::Text(
                        "no_usable_peers_at_startup".into()
                    )
                );
            }
        }
    }
}
