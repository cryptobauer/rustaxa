//! Test-only status reads and signed coin submission through the production owners.

use std::sync::Arc;

use ethereum_types::{H160, U256};
use rustaxa_consensus::pbft::voting::PbftVoteType;
use rustaxa_execution::production_owner::socket_host::ProductionNetworkHost;
use rustaxa_execution::{ProductionApplication, ProductionQueryClient};
use rustaxa_types::transaction::{LegacyTransactionInput, LegacyTransactionSigner};
use serde_json::{Value, json};

use crate::network_status::network_status;

use super::super::account::parameters::{json_string, number};
use super::super::calls::parameters::bytes;
use super::super::{Dispatcher, Error, ParameterType};
use super::{internal, invalid_params};

impl Dispatcher {
    /// Registers Test RPC with the wallet, chain, and optional live network.
    /// Call this only when Test RPC is enabled. Successful submissions notify
    /// the caller once per transaction that enters the native pool.
    pub fn register_test_methods(
        &mut self,
        application: ProductionApplication,
        network: Option<Arc<ProductionNetworkHost>>,
        address: [u8; 20],
        chain_id: u64,
        observe: impl Fn([u8; 32]) + Send + Sync + 'static,
    ) {
        let query = application.query_client();
        let address = hex::encode(address);
        self.register_method("get_account_address", &[], move |_| {
            Ok(json!({"value": address}))
        });

        let host = network.clone();
        self.register_method("get_peer_count", &[], move |_| {
            Ok(json!({"value": host.as_deref().map_or(0, ProductionNetworkHost::ready_peers)}))
        });
        let host = network.clone();
        self.register_method("get_all_nodes", &[], move |_| {
            let mut nodes = Vec::new();
            if let Some(host) = &host {
                nodes = host
                    .nodes()
                    .map_err(internal)?
                    .into_iter()
                    .map(|node| {
                        json!({
                            "node_id": hex::encode(node.node.0.0),
                            "address": node.endpoint.address.to_string(),
                            "listen_port": node.endpoint.tcp_port,
                        })
                    })
                    .collect();
            }
            Ok(json!({"nodes_count": nodes.len(), "nodes": nodes}))
        });
        let reader = query.clone();
        self.register_method("get_node_status", &[], move |_| {
            node_status(&reader, network.as_deref())
        });
        let reader = query.clone();
        self.register_method(
            "get_sortition_change",
            &[ParameterType::Object],
            move |args| {
                let result = unsigned(&args[0]["period"])
                    .and_then(|period| {
                        reader
                            .sortition_params_change_by_period(period)
                            .map_err(internal)
                    })
                    .map_err(|_| invalid_params())?;
                if !result.found {
                    return Ok(Value::Null);
                }
                Ok(json!({
                    "interval_efficiency": result.interval_efficiency,
                    "period": result.period,
                    "threshold_upper": result.threshold_upper,
                    "kThresholdUpperMinValue": result.threshold_upper_min,
                }))
            },
        );

        let observe = Arc::new(observe);
        let sender = application.clone();
        let observer = Arc::clone(&observe);
        self.register_method(
            "send_coin_transaction",
            &[ParameterType::Object],
            move |args| {
                let params = &args[0];
                let signer = signer(&params["secret"])?;
                let nonce = if params["nonce"].is_null() {
                    query
                        .finalized_account(None, signer.address().0)
                        .map_err(internal)?
                        .ok_or_else(|| internal("bad optional access"))?
                        .nonce
                        .as_u64()
                        .unwrap_or(u64::MAX)
                        .wrapping_add(1)
                } else {
                    number(&json_string(&params["nonce"])?)?
                };
                let mut input = coin_input(params, chain_id, nonce)?;
                input.receiver = Some(receiver(&params["receiver"])?);
                let signed = signer.sign(&input).map_err(internal)?;
                let accepted_value = hex::encode(&signed);
                let report = sender
                    .submit_public_transaction_from_native_state(signed)
                    .map_err(internal)?;
                if report.transaction_observed {
                    observer(report.transaction_hash.0);
                }
                Ok(if report.accepted {
                    Value::String(accepted_value)
                } else {
                    json!({"status": report.message})
                })
            },
        );
        self.register_method(
            "send_coin_transactions",
            &[ParameterType::Object],
            move |args| send_many(&application, chain_id, &args[0], &*observe),
        );
    }
}

fn node_status(
    query: &ProductionQueryClient,
    network: Option<&ProductionNetworkHost>,
) -> Result<Value, Error> {
    let live = query.consensus_live_status().map_err(internal)?;
    let votes = query.consensus_vote_status().map_err(internal)?;
    let threshold = query
        .pbft_vote_threshold(live.finalized_chain_size, PbftVoteType::Cert)
        .map_err(internal)?;
    let pool = query.transaction_pool_status().map_err(internal)?;
    let counts = query.chain_stats().map_err(internal)?;
    let consensus = query.consensus_status().map_err(internal)?;
    let (syncing, seconds, peers, nodes) = match network {
        Some(host) => {
            let sync = host.sync_status().map_err(internal)?;
            (
                sync.active,
                sync.elapsed_ms / 1_000,
                host.ready_peers(),
                host.nodes().map_err(internal)?.len(),
            )
        }
        None => (false, 0, 0, 0),
    };
    Ok(json!({
        "synced": !syncing,
        "syncing_seconds": seconds,
        "peer_count": peers,
        "node_count": nodes,
        "blk_executed": counts.dag_blocks_executed,
        "blk_count": counts.dag_blocks_count,
        "trx_executed": counts.transactions_executed,
        "trx_count": counts.transactions_count,
        "dag_level": consensus.latest_dag_level,
        "pbft_size": live.finalized_chain_size,
        "pbft_sync_period": live.syncing_period,
        "pbft_round": live.round,
        "dpos_total_votes": votes.total_eligible_votes.unwrap_or(0),
        "dpos_node_votes": votes.current_node_votes.unwrap_or(0),
        "dpos_quorum": if threshold.has_threshold { threshold.threshold } else { 0 },
        "pbft_sync_queue_size": live.sync_queue_size,
        "trx_pool_size": pool.queue_size,
        "trx_nonfinalized_size": pool.non_finalized_size,
        "network": network_status(network).map_err(internal)?,
    }))
}

fn send_many(
    application: &ProductionApplication,
    chain_id: u64,
    params: &Value,
    observe: &dyn Fn([u8; 32]),
) -> Result<Value, Error> {
    let signer = signer(&params["secret"])?;
    let mut nonce = unsigned(&params["nonce"])?;
    let mut input = coin_input(params, chain_id, nonce)?;
    let count = unsigned(&params["transaction_count"])?;
    let recipients = match &params["receiver"] {
        Value::Array(values) => values.iter().map(receiver).collect::<Result<Vec<_>, _>>()?,
        Value::Object(values) => values
            .values()
            .map(receiver)
            .collect::<Result<Vec<_>, _>>()?,
        _ => Vec::new(),
    };
    if count == 0 {
        return Ok(json!({"status": 0}));
    }
    if recipients.is_empty() {
        return Err(invalid_params());
    }
    let mut recipients = recipients.into_iter().cycle();
    for inserted in 0..count {
        input.nonce = nonce.into();
        input.receiver = recipients.next();
        nonce = nonce.wrapping_add(1);
        let signed = signer.sign(&input).map_err(internal)?;
        let report = application
            .submit_public_transaction_from_native_state(signed)
            .map_err(internal)?;
        if report.transaction_observed {
            observe(report.transaction_hash.0);
        }
        if !report.accepted {
            return Ok(json!({"err": report.message, "status": inserted}));
        }
    }
    Ok(json!({"status": count}))
}

fn signer(value: &Value) -> Result<LegacyTransactionSigner, Error> {
    let key = fixed_bytes::<32>(value)?;
    LegacyTransactionSigner::new(&key).map_err(|_| internal("Invalid transaction signature"))
}

fn receiver(value: &Value) -> Result<H160, Error> {
    fixed_bytes(value).map(H160)
}

fn fixed_bytes<const SIZE: usize>(value: &Value) -> Result<[u8; SIZE], Error> {
    let text = json_string(value)?;
    let data = bytes(&text).map_err(|_| internal("BadHexCharacter"))?;
    Ok(data.try_into().unwrap_or([0; SIZE]))
}

fn coin_input(params: &Value, chain_id: u64, nonce: u64) -> Result<LegacyTransactionInput, Error> {
    Ok(LegacyTransactionInput {
        nonce: nonce.into(),
        value: boost_number(&json_string(&params["value"])?)?,
        gas_price: boost_number(&json_string(&params["gasPrice"])?)?,
        gas: number(&json_string(&params["gas"])?)?,
        data: Vec::new(),
        receiver: None,
        chain_id,
    })
}

fn boost_number(text: &str) -> Result<U256, Error> {
    let (negative, digits) = match text.strip_prefix('-') {
        Some(digits) => (true, digits),
        None => (false, text),
    };
    let radix = if let Some(digits) = digits
        .strip_prefix("0x")
        .or_else(|| digits.strip_prefix("0X"))
    {
        return parse_word(digits, 16, negative);
    } else if digits.starts_with('0') {
        8
    } else {
        10
    };
    parse_word(digits, radix, negative)
}

fn parse_word(digits: &str, radix: u32, negative: bool) -> Result<U256, Error> {
    let mut word = U256::zero();
    for digit in digits.chars() {
        let digit = digit
            .to_digit(radix)
            .ok_or_else(|| internal("Unexpected content found while parsing character string."))?;
        word = word.overflowing_mul(U256::from(radix)).0;
        word = word.overflowing_add(U256::from(digit)).0;
    }
    Ok(if negative {
        U256::zero().overflowing_sub(word).0
    } else {
        word
    })
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "The legacy JSON reader truncates nonnegative reals after checking the u64 range."
)]
fn unsigned(value: &Value) -> Result<u64, Error> {
    match value {
        Value::Null => Ok(0),
        Value::Bool(boolean) => Ok(u64::from(*boolean)),
        Value::Number(number) => number
            .as_u64()
            .or_else(|| {
                number
                    .as_f64()
                    .filter(|value| (0.0..(u64::MAX as f64)).contains(value))
                    .map(|value| value as u64)
            })
            .ok_or_else(invalid_params),
        _ => Err(invalid_params()),
    }
}
