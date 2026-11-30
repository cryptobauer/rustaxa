//! Ethereum JSON fields for legacy transaction envelopes and finalized receipts.

use ethereum_types::{Bloom, BloomInput, U256};
use rlp::Rlp;
use rustaxa_consensus::{
    TransactionReceiptView, TransactionView, STORED_TRANSACTION_SOURCE_FINALIZED_REGULAR,
    STORED_TRANSACTION_SOURCE_FINALIZED_SYSTEM, STORED_TRANSACTION_SOURCE_MISSING,
    STORED_TRANSACTION_SOURCE_PENDING,
};
use rustaxa_types::transaction::LegacyTransactionEnvelope;
use serde_json::{json, Value};

use crate::receipt::{decode_receipt, LogEntry};

use super::{hex_data, owner_error, quantity, Error};

#[derive(Clone, Copy)]
struct Location<'a> {
    block_number: u64,
    block_hash: &'a [u8; 32],
    transaction_index: u32,
}

impl Location<'_> {
    fn insert(self, value: &mut Value) {
        value["blockNumber"] = quantity(self.block_number).into();
        value["blockHash"] = hex_data(self.block_hash).into();
        value["transactionIndex"] = quantity(self.transaction_index).into();
    }
}

pub(super) fn format_transaction(view: &TransactionView) -> Result<Value, Error> {
    let mut value = format_transaction_payload(view)?;
    if value.is_null() {
        return Ok(value);
    }
    let location = (view.location_found && view.block_hash_found).then_some(Location {
        block_number: view.block_number,
        block_hash: &view.block_hash,
        transaction_index: view.transaction_index,
    });
    add_transaction_location(&mut value, location);
    Ok(value)
}

/// Formats a native transaction without block location fields. Missing
/// transactions return null. Unknown sources and invalid envelopes return errors.
pub(crate) fn format_transaction_payload(view: &TransactionView) -> Result<Value, Error> {
    if !view.found {
        return Ok(Value::Null);
    }
    let Some(transaction) = materialize(
        view.source,
        &view.transaction_rlp,
        &view.hash,
        "CONSENSUS_QUERY_ETH_TRANSACTION_UNKNOWN_SOURCE",
        "CONSENSUS_QUERY_ETH_TRANSACTION_HASH_MISMATCH",
    )?
    else {
        return Ok(Value::Null);
    };
    transaction_json(
        &transaction,
        view.source == STORED_TRANSACTION_SOURCE_FINALIZED_SYSTEM,
    )
}

fn add_transaction_location(value: &mut Value, location: Option<Location<'_>>) {
    if let Some(location) = location {
        location.insert(value);
    } else {
        value["blockNumber"] = Value::Null;
        value["blockHash"] = Value::Null;
        value["transactionIndex"] = Value::Null;
    }
}

fn materialize(
    source: u8,
    rlp: &[u8],
    hash: &[u8; 32],
    unknown_source: &'static str,
    hash_mismatch: &'static str,
) -> Result<Option<LegacyTransactionEnvelope>, Error> {
    let decode = match source {
        STORED_TRANSACTION_SOURCE_FINALIZED_SYSTEM => LegacyTransactionEnvelope::decode_system,
        STORED_TRANSACTION_SOURCE_PENDING | STORED_TRANSACTION_SOURCE_FINALIZED_REGULAR => {
            LegacyTransactionEnvelope::decode
        }
        STORED_TRANSACTION_SOURCE_MISSING => return Ok(None),
        _ => return Err(Error::Internal(unknown_source.into())),
    };
    let transaction = decode(rlp).map_err(owner_error)?;
    if &transaction.hash.0 != hash {
        return Err(Error::Internal(hash_mismatch.into()));
    }
    Ok(Some(transaction))
}

fn transaction_json(
    transaction: &LegacyTransactionEnvelope,
    is_system: bool,
) -> Result<Value, Error> {
    let (r, s, v) = transaction_signature(transaction, is_system)?;
    let mut signature = [0; 65];
    signature[..32].copy_from_slice(&r.to_big_endian());
    signature[32..64].copy_from_slice(&s.to_big_endian());
    signature[64] = v;
    let chain_id = if is_system { 0 } else { transaction.chain_id };
    let mut value = json!({
        "hash": hex_data(transaction.hash.as_bytes()),
        "from": hex_data(transaction.sender.unwrap_or_default().as_bytes()),
        "nonce": quantity(transaction.nonce),
        "value": quantity(transaction.value),
        "gasPrice": quantity(transaction.gas_price),
        "gas": quantity(transaction.gas),
        "sig": hex_data(&signature),
        "input": hex_data(&transaction.data),
        "chainId": quantity(chain_id),
        "r": quantity(r),
        "s": quantity(s),
        "v": format!("0x{v}"),
    });
    if let Some(receiver) = transaction.receiver {
        value["to"] = hex_data(receiver.as_bytes()).into();
    }
    Ok(value)
}

/// Returns the legacy wire signature scalars and recovery byte. A system
/// transaction uses the raw byte in the envelope. Invalid RLP returns an error.
fn transaction_signature(
    transaction: &LegacyTransactionEnvelope,
    is_system: bool,
) -> Result<(U256, U256, u8), Error> {
    let rlp = Rlp::new(&transaction.rlp);
    let raw_v = rlp.val_at::<U256>(6).map_err(owner_error)?;
    let r = signature_scalar(&rlp, 7)?;
    let s = signature_scalar(&rlp, 8)?;
    let v = if is_system {
        raw_v.low_u32() as u8
    } else if r.is_zero() && s.is_zero() {
        0
    } else {
        let chain_id = transaction.chain_id;
        let offset = if chain_id == 0 {
            U256::from(27)
        } else {
            U256::from(chain_id) * 2 + 35
        };
        raw_v
            .checked_sub(offset)
            .ok_or_else(|| Error::Internal("Invalid transaction recovery ID".into()))?
            .low_u32() as u8
    };
    Ok((r, s, v))
}

fn signature_scalar(rlp: &Rlp<'_>, index: usize) -> Result<U256, Error> {
    let field = rlp.at(index).map_err(owner_error)?;
    let bytes = field.data().map_err(owner_error)?;
    if bytes.len() > 32 {
        return Err(Error::Internal(
            "Transaction signature exceeds 32 bytes".into(),
        ));
    }
    Ok(U256::from_big_endian(bytes))
}

pub(super) fn format_receipt(view: &TransactionReceiptView) -> Result<Value, Error> {
    let Some(transaction) = receipt_transaction(view)? else {
        return Ok(Value::Null);
    };
    let location = receipt_location(view)?;
    receipt_json(&transaction, view, location)
}

/// Formats a finalized receipt and its transaction using the same envelope.
/// Missing receipts return a pair of nulls. Invalid records return an error.
pub(crate) fn format_receipt_with_transaction(
    view: &TransactionReceiptView,
) -> Result<(Value, Value), Error> {
    let Some(transaction) = receipt_transaction(view)? else {
        return Ok((Value::Null, Value::Null));
    };
    let location = receipt_location(view)?;
    let mut transaction_value = transaction_json(
        &transaction,
        view.transaction_source == STORED_TRANSACTION_SOURCE_FINALIZED_SYSTEM,
    )?;
    location.insert(&mut transaction_value);
    Ok((
        receipt_json(&transaction, view, location)?,
        transaction_value,
    ))
}

fn receipt_transaction(
    view: &TransactionReceiptView,
) -> Result<Option<LegacyTransactionEnvelope>, Error> {
    if !view.found {
        return Ok(None);
    }
    materialize(
        view.transaction_source,
        &view.transaction_rlp,
        &view.transaction_hash,
        "CONSENSUS_QUERY_ETH_RECEIPT_TRANSACTION_UNKNOWN_SOURCE",
        "CONSENSUS_QUERY_ETH_RECEIPT_TRANSACTION_HASH_MISMATCH",
    )
}

fn receipt_location(view: &TransactionReceiptView) -> Result<Location<'_>, Error> {
    if !view.block_hash_found {
        return Err(Error::Internal(
            "CONSENSUS_QUERY_ETH_RECEIPT_BLOCK_HASH_MISSING".into(),
        ));
    }
    Ok(Location {
        block_number: view.block_number,
        block_hash: &view.block_hash,
        transaction_index: view.transaction_index,
    })
}

fn receipt_json(
    transaction: &LegacyTransactionEnvelope,
    view: &TransactionReceiptView,
    location: Location<'_>,
) -> Result<Value, Error> {
    let receipt = decode_receipt(&view.receipt_rlp).map_err(owner_error)?;
    let sender = transaction
        .sender
        .ok_or_else(|| Error::Internal("InvalidSignature".into()))?;
    let mut bloom = Bloom::default();
    let logs: Vec<_> = receipt
        .logs
        .iter()
        .enumerate()
        .map(|(index, log)| {
            bloom.accrue(BloomInput::Raw(&log.address));
            for topic in &log.topics {
                bloom.accrue(BloomInput::Raw(topic));
            }
            format_log(
                log,
                location.block_number,
                location.block_hash,
                &view.transaction_hash,
                location.transaction_index,
                index,
            )
        })
        .collect();
    let mut value = json!({
        "transactionHash": hex_data(&view.transaction_hash),
        "from": hex_data(sender.as_bytes()),
        "to": transaction.receiver.map(|receiver| hex_data(receiver.as_bytes())),
        "status": format!("0x{}", receipt.status),
        "gasUsed": quantity(receipt.gas_used),
        "cumulativeGasUsed": quantity(receipt.cumulative_gas_used),
        "contractAddress": receipt.created_contract.map(|address| hex_data(&address)),
        "logsBloom": hex_data(bloom.as_bytes()),
        "logs": logs,
    });
    location.insert(&mut value);
    Ok(value)
}

/// Formats a finalized receipt log. Its index is relative to the receipt.
pub(crate) fn format_log(
    log: &LogEntry,
    block_number: u64,
    block_hash: &[u8; 32],
    transaction_hash: &[u8; 32],
    transaction_index: u32,
    log_index: usize,
) -> Value {
    let topics: Vec<_> = log.topics.iter().map(|topic| hex_data(topic)).collect();
    let mut value = json!({
        "transactionHash": hex_data(transaction_hash),
        "removed": false,
        "data": hex_data(&log.data),
        "address": hex_data(&log.address),
        "logIndex": quantity(log_index),
        "topics": topics,
    });
    Location {
        block_number,
        block_hash,
        transaction_index,
    }
    .insert(&mut value);
    value
}
