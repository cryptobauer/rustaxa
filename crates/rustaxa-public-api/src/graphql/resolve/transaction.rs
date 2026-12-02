//! Resolves the canonical transaction envelope and, when selected, its receipt.

use async_graphql::dynamic::{FieldValue, ResolverContext};
use async_graphql::{Error, Result};
use ethereum_types::U256;
use rlp::Rlp;
use rustaxa_consensus::TransactionView;
use rustaxa_types::transaction::LegacyTransactionEnvelope;
use std::sync::{Arc, OnceLock};

use crate::receipt::{Receipt, decode_receipt};

use super::{FieldResult, account, block, list, owned, prefixed, query, read, scalar, unavailable};

struct Transaction {
    view: TransactionView,
    decoded: OnceLock<std::result::Result<LegacyTransactionEnvelope, String>>,
    receipt: OnceLock<std::result::Result<Option<Receipt>, String>>,
}

struct Log {
    transaction: Arc<Transaction>,
    index: usize,
}

pub(super) fn object(view: TransactionView) -> FieldResult {
    if !view.found {
        return Ok(None);
    }
    owned(Arc::new(Transaction {
        view,
        decoded: OnceLock::new(),
        receipt: OnceLock::new(),
    }))
}

impl Transaction {
    fn envelope(&self) -> Result<&LegacyTransactionEnvelope> {
        self.decoded
            .get_or_init(|| {
                let decode = if self.view.is_system {
                    LegacyTransactionEnvelope::decode_system
                } else {
                    LegacyTransactionEnvelope::decode
                };
                decode(&self.view.transaction_rlp).map_err(|error| error.to_string())
            })
            .as_ref()
            .map_err(|message| Error::new(message.clone()))
    }

    fn receipt(&self, context: &ResolverContext<'_>) -> Result<Option<&Receipt>> {
        let query = query(context)?;
        self.receipt
            .get_or_init(|| {
                let receipt = query
                    .transaction_receipt_by_hash(self.view.hash)
                    .map_err(|error| error.to_string())?;
                if receipt.found {
                    decode_receipt(&receipt.receipt_rlp)
                        .map(Some)
                        .map_err(|error| error.to_string())
                } else {
                    Ok(None)
                }
            })
            .as_ref()
            .map(Option::as_ref)
            .map_err(|message| Error::new(message.clone()))
    }

    fn signature(&self, index: usize) -> Result<U256> {
        let raw = Rlp::new(&self.view.transaction_rlp);
        let bytes = read(read(raw.at(index))?.data())?;
        if bytes.len() > 32 {
            return Err(Error::new("Transaction signature exceeds 32 bytes"));
        }
        Ok(U256::from_big_endian(bytes))
    }

    fn recovery_id(&self) -> Result<u8> {
        let raw_v = self.signature(6)?;
        if self.view.is_system {
            return read(u8::try_from(raw_v.low_u64()));
        }
        let chain_id = self.envelope()?.chain_id;
        let offset = if chain_id == 0 {
            U256::from(27)
        } else {
            U256::from(chain_id) * 2 + 35
        };
        if self.signature(7)?.is_zero() && self.signature(8)?.is_zero() {
            Ok(0)
        } else {
            Ok(raw_v
                .checked_sub(offset)
                .ok_or_else(|| Error::new("Invalid transaction recovery ID"))?
                .low_u32() as u8)
        }
    }
}

pub(super) fn field(context: &ResolverContext<'_>, name: &str) -> FieldResult {
    let transaction = context
        .parent_value
        .try_downcast_ref::<Arc<Transaction>>()?;
    match name {
        "hash" => scalar(hex::encode(transaction.view.hash)),
        "nonce" => scalar(transaction.envelope()?.nonce.to_string()),
        "index" => scalar(transaction.view.transaction_index),
        "from" => {
            let sender = transaction
                .envelope()?
                .sender
                .ok_or_else(|| Error::new("Invalid transaction sender"))?;
            account::object(sender.0, Some(transaction.view.block_number))
        }
        "to" => match transaction.envelope()?.receiver {
            Some(receiver) => account::object(receiver.0, Some(transaction.view.block_number)),
            None => Ok(None),
        },
        "value" => scalar(transaction.envelope()?.value.to_string()),
        "gasPrice" => scalar(transaction.envelope()?.gas_price.to_string()),
        "gas" => scalar(transaction.envelope()?.gas),
        "inputData" => scalar(prefixed(&transaction.envelope()?.data)),
        "block" => block::by_number(query(context)?, transaction.view.block_number),
        "status" => receipt_field(transaction, context, |receipt| scalar(receipt.status)),
        "gasUsed" => receipt_field(transaction, context, |receipt| scalar(receipt.gas_used)),
        "cumulativeGasUsed" => receipt_field(transaction, context, |receipt| {
            scalar(receipt.cumulative_gas_used)
        }),
        "createdContract" => receipt_field(transaction, context, |receipt| {
            match receipt.created_contract {
                Some(address) => account::object(address, None),
                None => Ok(None),
            }
        }),
        "logs" => receipt_field(transaction, context, |receipt| {
            list((0..receipt.logs.len()).map(|index| {
                FieldValue::owned_any(Log {
                    transaction: Arc::clone(transaction),
                    index,
                })
            }))
        }),
        "r" => scalar(format!("{:#x}", transaction.signature(7)?)),
        "s" => scalar(format!("{:#x}", transaction.signature(8)?)),
        "v" => scalar(format!("0x{}", transaction.recovery_id()?)),
        _ => unavailable("Transaction", name),
    }
}

fn receipt_field(
    transaction: &Transaction,
    context: &ResolverContext<'_>,
    resolve: impl FnOnce(&Receipt) -> FieldResult,
) -> FieldResult {
    match transaction.receipt(context)? {
        Some(receipt) => resolve(receipt),
        None => Ok(None),
    }
}

pub(super) fn log_field(context: &ResolverContext<'_>, name: &str) -> FieldResult {
    let log = context.parent_value.try_downcast_ref::<Log>()?;
    let entry = &log
        .transaction
        .receipt(context)?
        .ok_or_else(|| Error::new("Log receipt is missing"))?
        .logs[log.index];
    match name {
        "index" => scalar(log.index),
        "account" => account::object(entry.address, None),
        "topics" => list(
            entry
                .topics
                .iter()
                .map(|topic| FieldValue::value(prefixed(topic))),
        ),
        "data" => scalar(prefixed(&entry.data)),
        "transaction" => owned(Arc::clone(&log.transaction)),
        _ => unavailable("Log", name),
    }
}
