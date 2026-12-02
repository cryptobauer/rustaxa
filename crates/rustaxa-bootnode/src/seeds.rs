//! Select bootstrap peers from the node's chain profiles.

use anyhow::{Context, Result};
use rustaxa_network::discovery::DiscoverySeed;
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

/// Returns the configured seed names and identities for one chain. Skip the
/// local identity. A malformed hexadecimal identity is an error.
pub(super) fn for_chain(chain_id: u32, local_node: NodeId) -> Result<Vec<DiscoverySeed>> {
    let mut peers = Vec::new();
    for seed in configured(chain_id)? {
        let mut bytes = [0; 64];
        hex::decode_to_slice(seed.id.strip_prefix("0x").unwrap_or(&seed.id), &mut bytes)
            .with_context(|| format!("invalid discovery identity for {}", seed.ip))?;
        let node = NodeId::new(bytes);
        if node == local_node {
            continue;
        }
        peers.push(DiscoverySeed {
            node,
            address: seed.ip,
            port: seed.port,
            trusted: false,
        });
    }
    Ok(peers)
}

#[cfg(test)]
mod tests {
    use super::{NodeId, for_chain};

    #[test]
    fn selects_only_the_requested_chain_profile() {
        let local = NodeId::new([0; 64]);
        for (chain_id, domain) in [(841, "mainnet"), (842, "testnet"), (843, "devnet")] {
            let seeds = for_chain(chain_id, local).unwrap();
            assert!(!seeds.is_empty());
            assert!(
                seeds
                    .iter()
                    .all(|seed| seed.address.ends_with(&format!(".{domain}.taraxa.io")))
            );
            let local = seeds[0].node;
            let others = for_chain(chain_id, local).unwrap();
            assert_eq!(others.len(), seeds.len() - 1);
            assert!(others.iter().all(|seed| seed.node != local));
        }
        assert!(for_chain(10001, local).unwrap().is_empty());
    }
}
