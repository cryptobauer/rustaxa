//! Select and resolve bootstrap peers from the node's chain profiles.

use std::net::{IpAddr, ToSocketAddrs};

use anyhow::{Context, Result};
use rustaxa_network::discovery::{DiscoveryEndpoint, DiscoveryPeer};
use rustaxa_types::ethereum::NodeId;
use serde::Deserialize;

#[derive(Deserialize)]
struct Profile {
    network: Network,
}

#[derive(Deserialize)]
struct Network {
    boot_nodes: Vec<Seed>,
}

#[derive(Deserialize)]
struct Seed {
    id: String,
    ip: String,
    port: u16,
}

/// Selects the built-in peers for mainnet, testnet, or devnet. Custom chains
/// have no built-in seeds. The profile data match the node's operator defaults.
fn configured(chain_id: u32) -> Result<Vec<Seed>> {
    let profile = match chain_id {
        841 => include_str!("../../rustaxa-config/src/node_profiles/mainnet.toml"),
        842 => include_str!("../../rustaxa-config/src/node_profiles/testnet.toml"),
        843 => include_str!("../../rustaxa-config/src/node_profiles/devnet.toml"),
        _ => return Ok(Vec::new()),
    };
    let parsed: Profile =
        toml_edit::de::from_str(profile).context("read built-in discovery peers")?;
    Ok(parsed.network.boot_nodes)
}

/// Resolves configured seeds that the local socket can reach. Skip the local
/// identity and unavailable DNS entries. A bad configured identity is an error.
pub(super) fn resolve(
    chain_id: u32,
    local_node: NodeId,
    listen_ip: IpAddr,
    verbosity: u8,
) -> Result<Vec<DiscoveryPeer>> {
    let mut peers = Vec::new();
    for seed in configured(chain_id)? {
        let mut bytes = [0; 64];
        hex::decode_to_slice(seed.id.strip_prefix("0x").unwrap_or(&seed.id), &mut bytes)
            .with_context(|| format!("invalid discovery identity for {}", seed.ip))?;
        let node = NodeId::new(bytes);
        if node == local_node {
            continue;
        }
        let address = (seed.ip.as_str(), seed.port)
            .to_socket_addrs()
            .ok()
            .and_then(|mut addresses| {
                addresses.find(|address| address.is_ipv4() == listen_ip.is_ipv4())
            });
        if let Some(address) = address {
            peers.push(DiscoveryPeer {
                node,
                endpoint: DiscoveryEndpoint {
                    address: address.ip(),
                    udp_port: address.port(),
                    tcp_port: address.port(),
                },
            });
        } else if verbosity > 0 {
            eprintln!(
                "taraxa-bootnode: no {} address for discovery seed {}",
                if listen_ip.is_ipv4() { "IPv4" } else { "IPv6" },
                seed.ip
            );
        }
    }
    Ok(peers)
}

#[cfg(test)]
mod tests {
    use super::configured;

    #[test]
    fn selects_only_the_requested_chain_profile() {
        for (chain_id, domain) in [(841, "mainnet"), (842, "testnet"), (843, "devnet")] {
            let seeds = configured(chain_id).unwrap();
            assert!(!seeds.is_empty());
            assert!(
                seeds
                    .iter()
                    .all(|seed| seed.ip.ends_with(&format!(".{domain}.taraxa.io")))
            );
        }
        assert!(configured(10001).unwrap().is_empty());
    }
}
