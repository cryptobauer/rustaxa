//! Ethereum block, transaction, and receipt reads from the production query client.

mod header;
mod transaction;

use rustaxa_execution::ProductionQueryClient;
use serde_json::Value;

use super::account::parameters::{block_argument, block_hash, block_number, json_string, number};
use super::{Dispatcher, Error, ParameterType};

pub(crate) use header::{decode_header, format_header};
pub(crate) use transaction::{
    format_log, format_receipt_with_transaction, format_transaction_payload,
};

use transaction::{format_receipt, format_transaction};

impl Dispatcher {
    /// Registers finalized block queries, transaction count and index queries,
    /// pending or finalized transaction lookup, and finalized receipt queries.
    /// An absent item returns null. Missing counts and receipt lists are empty.
    /// Query and decoding failures return RPC errors.
    pub fn register_eth_block_reads(&mut self, query: ProductionQueryClient) {
        use ParameterType::{Any, Boolean, String};

        let by_hash = query.clone();
        self.register_method("eth_getBlockByHash", &[String, Boolean], move |args| {
            let hash = block_hash(args[0].as_str().unwrap())?;
            let Some(block) = find_block(&by_hash, hash)? else {
                return Ok(Value::Null);
            };
            read_block(&by_hash, block, args[1].as_bool().unwrap())
        });

        let by_number = query.clone();
        self.register_method("eth_getBlockByNumber", &[Any, Boolean], move |args| {
            let block = resolve_block(&by_number, block_number(&json_string(&args[0])?)?)?;
            read_block(&by_number, block, args[1].as_bool().unwrap())
        });

        let count_by_hash = query.clone();
        self.register_method(
            "eth_getBlockTransactionCountByHash",
            &[String],
            move |args| {
                let hash = block_hash(args[0].as_str().unwrap())?;
                Ok(quantity(
                    count_by_hash
                        .transaction_count_by_block_hash(hash)
                        .map_err(owner_error)?,
                )
                .into())
            },
        );

        let count_by_number = query.clone();
        self.register_method(
            "eth_getBlockTransactionCountByNumber",
            &[Any],
            move |args| {
                let block =
                    resolve_block(&count_by_number, block_number(&json_string(&args[0])?)?)?;
                Ok(quantity(
                    count_by_number
                        .transaction_count_by_block_number(block)
                        .map_err(owner_error)?,
                )
                .into())
            },
        );

        let transaction_by_hash = query.clone();
        self.register_method("eth_getTransactionByHash", &[String], move |args| {
            let hash = block_hash(args[0].as_str().unwrap())?;
            let transaction = transaction_by_hash
                .transaction_by_hash(hash)
                .map_err(owner_error)?;
            format_transaction(&transaction)
        });

        let tx_by_block_hash = query.clone();
        self.register_method(
            "eth_getTransactionByBlockHashAndIndex",
            &[String, String],
            move |args| {
                let index = number(args[1].as_str().unwrap())?;
                let hash = block_hash(args[0].as_str().unwrap())?;
                let transaction = tx_by_block_hash
                    .transaction_by_block_hash_and_index(hash, index)
                    .map_err(owner_error)?;
                format_transaction(&transaction)
            },
        );

        let tx_by_block_number = query.clone();
        self.register_method(
            "eth_getTransactionByBlockNumberAndIndex",
            &[Any, Any],
            move |args| {
                #[allow(
                    clippy::cast_possible_truncation,
                    reason = "The legacy block-number overload uses the low 32 bits of the parsed index."
                )]
                let index = number(&json_string(&args[1])?)? as u32;
                let block =
                    resolve_block(&tx_by_block_number, block_number(&json_string(&args[0])?)?)?;
                let transaction = tx_by_block_number
                    .transaction_by_block_number_and_index(block, u64::from(index))
                    .map_err(owner_error)?;
                format_transaction(&transaction)
            },
        );

        let receipt_by_hash = query.clone();
        self.register_method("eth_getTransactionReceipt", &[String], move |args| {
            let hash = block_hash(args[0].as_str().unwrap())?;
            let receipt = receipt_by_hash
                .transaction_receipt_by_hash(hash)
                .map_err(owner_error)?;
            format_receipt(&receipt)
        });

        self.register_method("eth_getBlockReceipts", &[Any], move |args| {
            let block = block_argument(&args[0], |hash| find_block(&query, hash))?;
            let block = resolve_block(&query, block)?;
            query
                .transaction_receipts_by_block_number(block)
                .map_err(owner_error)?
                .iter()
                .map(|receipt| {
                    let value = format_receipt(receipt)?;
                    if value.is_null() {
                        return Err(Error::Internal(
                            "CONSENSUS_QUERY_ETH_BLOCK_RECEIPT_TRANSACTION_MISSING".into(),
                        ));
                    }
                    Ok(value)
                })
                .collect::<Result<Vec<_>, _>>()
                .map(Value::Array)
        });
    }
}

fn read_block(
    query: &ProductionQueryClient,
    number: u64,
    include_transactions: bool,
) -> Result<Value, Error> {
    let block = query
        .final_chain_block_by_number(number)
        .map_err(owner_error)?;
    let Some(header) = decode_header(&block)? else {
        return Ok(Value::Null);
    };
    let transactions = if include_transactions {
        query
            .transactions_by_block_number(number)
            .map_err(owner_error)?
            .into_iter()
            .map(|transaction| {
                let value = format_transaction(&transaction)?;
                if value.is_null() {
                    return Err(Error::Internal(
                        "CONSENSUS_QUERY_ETH_BLOCK_TRANSACTION_MATERIALIZE_MISSING".into(),
                    ));
                }
                Ok(value)
            })
            .collect::<Result<Vec<_>, _>>()?
    } else {
        query
            .transaction_hashes_by_block_number(number)
            .map_err(owner_error)?
            .iter()
            .map(|hash| Value::from(hex_data(hash)))
            .collect()
    };
    let mut block = format_header(&header);
    block["transactions"] = Value::Array(transactions);
    Ok(block)
}

fn find_block(query: &ProductionQueryClient, hash: [u8; 32]) -> Result<Option<u64>, Error> {
    let lookup = query
        .final_chain_block_number_by_hash(hash)
        .map_err(owner_error)?;
    Ok(lookup.found.then_some(lookup.value))
}

fn resolve_block(query: &ProductionQueryClient, block: Option<u64>) -> Result<u64, Error> {
    match block {
        Some(number) => Ok(number),
        None => query.final_chain_last_block_number().map_err(owner_error),
    }
}

fn owner_error(error: impl std::fmt::Display) -> Error {
    Error::Internal(error.to_string())
}

fn hex_data(value: &[u8]) -> String {
    format!("0x{}", hex::encode(value))
}

fn quantity(value: impl std::fmt::LowerHex) -> String {
    format!("0x{value:x}")
}

#[cfg(test)]
mod tests;
