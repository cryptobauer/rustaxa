//! Encodes domain query results in the legacy Taraxa public JSON format.

use std::fmt::LowerHex;

use ethereum_types::U256;
use rustaxa_consensus::DagBlockView;
use serde_json::{Value, json};

use super::{Error, invalid_params};

/// Encodes the legacy PBFT schedule object, or null for a missing period.
pub fn pbft_schedule_block_json(view: rustaxa_consensus::PbftScheduleBlockView) -> Value {
    use ethereum_types::H256;

    if !view.found {
        return Value::Null;
    }
    let extra = view.extra_data;
    let extra_data = if view.has_extra_data {
        json!({
            "major_version": extra.major_version,
            "minor_version": extra.minor_version,
            "patch_version": extra.patch_version,
            "net_version": extra.net_version,
            "node_implementation": extra.node_implementation,
            "pillar_block_hash": if extra.has_pillar_block_hash { format!("{:x}", H256(extra.pillar_block_hash)) } else { String::new() },
        })
    } else {
        json!("")
    };
    json!({
        "prev_block_hash": view.prev_block_hash,
        "dag_block_hash_as_pivot": view.dag_block_hash_as_pivot,
        "order_hash": view.order_hash,
        "final_chain_hash": view.final_chain_hash,
        "period": format!("{:#x}", view.period),
        "timestamp": format!("{:#x}", view.timestamp),
        "block_hash": view.block_hash,
        "signature": view.signature,
        "beneficiary": view.beneficiary,
        "reward_votes": view.reward_votes,
        "extra_data": extra_data,
        "schedule": {"dag_blocks_order": view.dag_blocks_order},
    })
}

/// Encodes a finalized pillar block, with signatures in stored order if requested.
pub fn pillar_block_json(data: rustaxa_types::PillarBlockData, include_signatures: bool) -> Value {
    let block = data.pillar_block;
    let changes: Vec<_> = block
        .validator_vote_count_changes
        .iter()
        .map(|change| json!({"address": change.address, "value": change.vote_count_change}))
        .collect();
    let mut result = json!({
        "pillar_block": {
            "pbft_period": format!("{:#x}", block.period),
            "state_root": block.state_root,
            "previous_pillar_block_hash": block.previous_pillar_block_hash,
            "bridge_root": block.bridge_root,
            "epoch": block.epoch,
            "validators_vote_counts_changes": changes,
            "hash": block.hash(),
        }
    });
    if include_signatures {
        result["signatures"] = data
            .pillar_votes
            .iter()
            .map(|vote| {
                let (r, vs) = vote.compact_signature_words();
                json!({"r": U256::from_big_endian(&r), "vs": U256::from_big_endian(&vs)})
            })
            .collect();
    }
    result
}

/// Encodes a DAG block with transaction hashes and its finalized period, if known.
pub(crate) fn dag_block_json(view: &DagBlockView) -> Value {
    dag_block_with_transactions(
        view,
        view.transactions
            .iter()
            .map(|hash| json!(hex_data(hash)))
            .collect(),
    )
}

pub(super) fn dag_block_with_transactions(view: &DagBlockView, transactions: Vec<Value>) -> Value {
    let mut result = json!({
        "pivot": hex_data(view.pivot),
        "level": quantity(view.level),
        "tips": view.tips.iter().map(hex_data).collect::<Vec<_>>(),
        "transactions": transactions,
        "trx_estimations": quantity(view.trx_estimations),
        "sig": hex_data(&view.signature),
        "hash": hex_data(view.hash),
        "sender": hex_data(view.sender),
        "timestamp": quantity(view.timestamp),
        "period": if view.finalized_period_found { quantity(view.finalized_period) } else { "-0x1".into() },
    });
    if view.has_vdf {
        result["vdf"] = json!({
            "proof": hex_data(&view.vdf_proof),
            "sol1": hex_data(&view.vdf_sol1),
            "sol2": hex_data(&view.vdf_sol2),
            "difficulty": quantity(view.vdf_difficulty),
        });
    }
    result
}

// FixedHash accepts odd lengths by padding the first nibble. The decoded hash
// becomes zero if it has a valid hex encoding of any other size.
pub(super) fn dag_hash(text: &str) -> Result<[u8; 32], Error> {
    let digits = text.strip_prefix("0x").unwrap_or(text).as_bytes();
    if !digits.iter().all(u8::is_ascii_hexdigit) {
        return Err(invalid_params(()));
    }
    let mut result = [0; 32];
    match digits.len() {
        63 => {
            hex::decode_to_slice([b'0', digits[0]], &mut result[..1]).map_err(invalid_params)?;
            hex::decode_to_slice(&digits[1..], &mut result[1..]).map_err(invalid_params)?;
        }
        64 => hex::decode_to_slice(digits, &mut result).map_err(invalid_params)?,
        _ => {}
    }
    Ok(result)
}

pub(super) fn quantity(number: impl LowerHex) -> String {
    format!("0x{number:x}")
}

pub(super) fn hex_data(bytes: impl AsRef<[u8]>) -> String {
    format!("0x{}", hex::encode(bytes))
}
