//! Taraxa chain queries and live network status for the public JSON-RPC dispatcher.

mod encoding;

use std::{collections::BTreeMap, sync::Arc};

use ethereum_types::U256;
use rustaxa_execution::{
    ProductionQueryClient, production_owner::socket_host::ProductionNetworkHost,
};
use serde_json::{Value, json};

use super::account::parameters::{json_string, number as legacy_number};
use super::block::format_transaction_payload;
use super::{Dispatcher, Error, ParameterType};
pub(crate) use encoding::dag_block_json;
use encoding::{dag_block_with_transactions, dag_hash, hex_data, quantity};
pub use encoding::{pbft_schedule_block_json, pillar_block_json};

/// Selected genesis and build information for the Taraxa RPC namespace.
#[derive(serde::Deserialize)]
pub struct TaraxaRpcConfig {
    /// Compiled Taraxa network protocol version.
    pub protocol_version: u64,
    /// The build metadata object returned by the daemon.
    pub version: Value,
    /// The selected genesis in the public Taraxa JSON format.
    pub genesis: Value,
    /// Activation period of the Ficus hardfork.
    pub ficus_activation_period: u64,
    /// Number of PBFT periods between pillar blocks.
    pub pillar_blocks_interval: u64,
}

impl Dispatcher {
    /// Registers Taraxa RPC methods from the selected genesis and native chain queries.
    /// The methods retain their individual JSON results for absent records.
    pub fn register_taraxa(&mut self, query: ProductionQueryClient, config: TaraxaRpcConfig) {
        let TaraxaRpcConfig {
            protocol_version,
            version,
            genesis,
            ficus_activation_period,
            pillar_blocks_interval,
        } = config;
        self.register_method("taraxa_protocolVersion", &[], move |_| {
            Ok(Value::String(quantity(protocol_version)))
        });
        self.register_method("taraxa_getVersion", &[], move |_| Ok(version.clone()));
        self.register_method("taraxa_getConfig", &[], move |_| Ok(genesis.clone()));

        let status = query.clone();
        self.register_method("taraxa_dagBlockLevel", &[], move |_| {
            Ok(json!(quantity(
                status
                    .consensus_status()
                    .map_err(invalid_params)?
                    .latest_dag_level
            )))
        });
        let status = query.clone();
        self.register_method("taraxa_dagBlockPeriod", &[], move |_| {
            Ok(json!(quantity(
                status
                    .consensus_status()
                    .map_err(invalid_params)?
                    .latest_dag_period
            )))
        });

        let dag = query.clone();
        let dag_params = &[ParameterType::String, ParameterType::Boolean];
        self.register_method("taraxa_getDagBlockByHash", dag_params, move |args| {
            let view = dag
                .dag_block_by_hash(dag_hash(args[0].as_str().unwrap())?)
                .map_err(invalid_params)?;
            if !view.found {
                return Ok(Value::Null);
            }
            dag_block(&dag, &view, args[1].as_bool().unwrap())
        });
        let dag = query.clone();
        self.register_method("taraxa_getDagBlockByLevel", dag_params, move |args| {
            let views = dag
                .dag_blocks_by_level(period(&args[0])?, 1)
                .map_err(invalid_params)?;
            let include_transactions = args[1].as_bool().unwrap();
            views
                .iter()
                .map(|view| dag_block(&dag, view, include_transactions))
                .collect::<Result<Vec<_>, _>>()
                .map(Value::Array)
        });

        let pbft = query.clone();
        let period_param = &[ParameterType::String];
        self.register_method(
            "taraxa_getScheduleBlockByPeriod",
            period_param,
            move |args| {
                pbft.pbft_schedule_block_by_period(period(&args[0])?)
                    .map(pbft_schedule_block_json)
                    .map_err(invalid_params)
            },
        );
        let pbft = query.clone();
        self.register_method("taraxa_pbftBlockHashByPeriod", period_param, move |args| {
            let result = pbft
                .pbft_block_hash_by_period(period(&args[0])?)
                .map_err(invalid_params)?;
            Ok(json!(if result.found {
                hex_data(result.hash)
            } else {
                String::new()
            }))
        });

        let versions = query.clone();
        self.register_method("taraxa_getNodeVersions", &[], move |_| {
            node_versions(&versions).map_err(invalid_params)
        });
        let stats = query.clone();
        self.register_method("taraxa_getChainStats", &[], move |_| {
            let stats = stats
                .chain_stats()
                .map_err(|error| Error::Internal(error.to_string()))?;
            Ok(json!({
                "pbft_period": stats.pbft_period,
                "dag_blocks_executed": stats.dag_blocks_executed,
                "transactions_executed": stats.transactions_executed,
            }))
        });

        let dpos = query.clone();
        let flexible_period_param = &[ParameterType::Any];
        self.register_method("taraxa_yield", flexible_period_param, move |args| {
            let value = dpos
                .final_chain_dpos_yield(period(&args[0])?)
                .map_err(invalid_params)?;
            Ok(json!(quantity(value)))
        });
        let dpos = query.clone();
        self.register_method("taraxa_totalSupply", flexible_period_param, move |args| {
            let value = dpos
                .final_chain_dpos_total_supply(period(&args[0])?)
                .map_err(invalid_params)?;
            Ok(json!(quantity(U256::from_big_endian(&value))))
        });

        let pillar = query.clone();
        self.register_method(
            "taraxa_getPillarBlockData",
            &[ParameterType::Any, ParameterType::Boolean],
            move |args| {
                let period = period(&args[0])?;
                if !is_pillar_period(period, ficus_activation_period, pillar_blocks_interval) {
                    return Ok(Value::Null);
                }
                let data = pillar
                    .pillar_block_data_by_period(period)
                    .map_err(invalid_params)?;
                Ok(data.map_or(Value::Null, |data| {
                    pillar_block_json(data, args[1].as_bool().unwrap())
                }))
            },
        );
        self.register_method("taraxa_getPeriodLambda", period_param, move |args| {
            let result = query
                .period_lambda_by_period(period(&args[0])?)
                .map_err(invalid_params)?;
            Ok(json!(if result.found {
                quantity(result.value)
            } else {
                String::new()
            }))
        });
    }

    /// Registers ready peer count, active P2P listener state, and PBFT sync progress.
    /// If the network is absent, the node has no ready peers or active sync.
    pub fn register_network_status(
        &mut self,
        query: ProductionQueryClient,
        network: Option<Arc<ProductionNetworkHost>>,
    ) {
        let peers = network.clone();
        self.register_method("net_peerCount", &[], move |_| {
            Ok(json!(quantity(
                peers
                    .as_deref()
                    .map_or(0, ProductionNetworkHost::ready_peers)
            )))
        });
        let listener = network.clone();
        self.register_method("net_listening", &[], move |_| {
            Ok(json!(
                listener
                    .as_deref()
                    .is_some_and(ProductionNetworkHost::is_running)
            ))
        });
        self.register_method("eth_syncing", &[], move |_| {
            let Some(network) = network.as_deref() else {
                return Ok(Value::Bool(false));
            };
            let sync = network
                .sync_status()
                .map_err(|error| Error::Internal(error.to_string()))?;
            if !sync.active {
                return Ok(Value::Bool(false));
            }
            let status = query
                .consensus_live_status()
                .map_err(|error| Error::Internal(error.to_string()))?;
            Ok(sync_json(status))
        });
    }
}

fn sync_json(status: rustaxa_consensus::ConsensusLiveStatus) -> Value {
    let current = quantity(status.finalized_chain_size);
    json!({
        "startingBlock": &current,
        "currentBlock": &current,
        "highestBlock": quantity(status.syncing_period),
    })
}

fn period(value: &Value) -> Result<u64, Error> {
    legacy_number(&json_string(value)?).map_err(invalid_params)
}

fn is_pillar_period(period: u64, activation: u64, interval: u64) -> bool {
    let first_period = if activation == 0 {
        interval
    } else {
        activation
    };
    period >= first_period && interval != 0 && period.is_multiple_of(interval)
}

fn dag_block(
    query: &ProductionQueryClient,
    view: &rustaxa_consensus::DagBlockView,
    include_transactions: bool,
) -> Result<Value, Error> {
    if !include_transactions {
        return Ok(dag_block_json(view));
    }
    let transactions = view
        .transactions
        .iter()
        .map(|&hash| {
            let transaction = query.transaction_by_hash(hash).map_err(invalid_params)?;
            let payload = format_transaction_payload(&transaction).map_err(invalid_params)?;
            if payload.is_null() {
                return Err(invalid_params(()));
            }
            Ok(payload)
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(dag_block_with_transactions(view, transactions))
}

fn node_versions(query: &ProductionQueryClient) -> anyhow::Result<Value> {
    const MAX_BLOCKS: u64 = 6000;
    let latest = query.final_chain_last_block_number()?;
    let mut by_node = BTreeMap::new();
    for period in ((latest.saturating_sub(MAX_BLOCKS) + 1)..=latest).rev() {
        let view = query.pbft_node_version_by_period(period)?;
        if !view.found {
            break;
        }
        by_node.entry(view.beneficiary).or_insert_with(|| {
            format!(
                "{}.{}.{}",
                view.major_version, view.minor_version, view.patch_version
            )
        });
    }

    let total = query.final_chain_dpos_eligible_total_vote_count(latest)?;
    let mut by_version: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for (address, version) in by_node {
        let votes = query.final_chain_dpos_eligible_vote_count(latest, address)?;
        by_version
            .entry(version)
            .or_default()
            .push((address, votes));
    }

    let mut nodes = Vec::new();
    let mut versions = Vec::new();
    for (version, members) in by_version {
        let mut votes = 0u32;
        for (address, count) in &members {
            nodes.push(
                json!({"node": hex::encode(address), "version": &version, "vote_count": count}),
            );
            #[allow(
                clippy::cast_possible_truncation,
                reason = "The legacy vote percentage uses unsigned 32-bit arithmetic."
            )]
            let count = *count as u32;
            votes = votes.wrapping_add(count);
        }
        let percentage = u64::from(votes.wrapping_mul(100))
            .checked_div(total)
            .ok_or_else(|| anyhow::anyhow!("TARAXA_NODE_VERSION_ZERO_TOTAL_VOTES"))?;
        versions.push(
            json!({"version": version, "node_count": members.len(), "vote_percentage": percentage}),
        );
    }
    Ok(json!({"nodes": nodes, "versions": versions}))
}

fn invalid_params(_: impl std::fmt::Debug) -> Error {
    Error::Procedure {
        code: -32602,
        message: "INVALID_PARAMS: Invalid method parameters (invalid name and/or type) recognised"
            .into(),
        data: Value::Null,
    }
}

#[cfg(test)]
mod tests;
