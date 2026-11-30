//! Public peer status from the native network. The legacy Test RPC and native
//! listeners can use the same status fields and defaults.

use rustaxa_execution::production_owner::socket_host::ProductionNetworkHost;
use serde_json::{json, Value};

/// Returns ready peer and sync-source status. A missing host yields the
/// legacy empty peer list and initial maxima.
pub fn network_status(network: Option<&ProductionNetworkHost>) -> anyhow::Result<Value> {
    let mut round = Maximum::default();
    let mut chain_size = Maximum::default();
    let mut dag_level = Maximum::default();
    let mut peers = Vec::new();
    let mut source = None;
    if let Some(network) = network {
        for peer in network.peers()? {
            let identity = hex::encode(peer.peer.node.0 .0);
            round.update(peer.round, &identity);
            chain_size.update(peer.chain_size, &identity);
            dag_level.update(peer.dag_level, &identity);
            peers.push(json!({
                "node_id": identity,
                "net_version": peer.lane,
                "dag_level": peer.dag_level,
                "pbft_size": peer.chain_size,
                "dag_synced": !peer.syncing
            }));
        }
        let sync = network.sync_status()?;
        if sync.active && sync.has_peer && sync.peer_id != [0; 64] {
            source = Some(hex::encode(sync.peer_id));
        }
    }
    let mut result = json!({
        "peers": peers,
        "peer_max_pbft_round": round.value,
        "peer_max_pbft_chain_size": chain_size.value,
        "peer_max_node_dag_level": dag_level.value,
        "peer_max_pbft_round_node_id": round.identity,
        "peer_max_pbft_chain_size_node_id": chain_size.identity,
        "peer_max_node_dag_level_node_id": dag_level.identity
    });
    if let Some(source) = source {
        result["syncing_from_node_id"] = json!(source);
    }
    Ok(result)
}

struct Maximum {
    value: u64,
    identity: String,
}

impl Default for Maximum {
    fn default() -> Self {
        Self {
            value: 1,
            identity: "0".repeat(128),
        }
    }
}

impl Maximum {
    fn update(&mut self, candidate: u64, identity: &str) {
        if candidate > self.value {
            self.value = candidate;
            self.identity = identity.to_owned();
        }
    }
}
