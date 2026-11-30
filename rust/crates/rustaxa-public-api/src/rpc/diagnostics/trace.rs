//! Trace call and replay requests for the native historical EVM.

use ethereum_types::{H160, U256};
use rlp::RlpStream;
use rustaxa_consensus::TransactionView;
use rustaxa_execution::ProductionQueryClient;
use rustaxa_types::transaction::LegacyTransactionEnvelope;
use serde_json::Value;

use super::super::account::parameters::{json_string, number};
use super::super::calls::parameters::bytes;
use super::super::{Dispatcher, Error, ParameterType};
use super::{field, internal, word};

#[derive(Default)]
struct TraceTransaction {
    sender: H160,
    gas_price: U256,
    receiver: Option<H160>,
    nonce: U256,
    value: U256,
    gas: u64,
    input: Vec<u8>,
}

#[derive(Default)]
pub(super) struct Options {
    pub(super) vm_trace: bool,
    pub(super) trace: bool,
}

pub(super) fn register(dispatcher: &mut Dispatcher, query: ProductionQueryClient, gas_limit: u64) {
    use ParameterType::{Array, Object, String};

    let reader = query.clone();
    dispatcher.register_method("debug_traceCall", &[Object, String], move |args| {
        let period = block_number(&reader, args[1].as_str().unwrap())?;
        let call = TraceTransaction::from_call(&reader, period, gas_limit, &args[0])?;
        execute(&reader, period, &[], &[call], None)
    });
    let reader = query.clone();
    dispatcher.register_method("trace_call", &[Object, Array, String], move |args| {
        let period = block_number(&reader, args[2].as_str().unwrap())?;
        let options = Options::parse(&args[1])?;
        let call = TraceTransaction::from_call(&reader, period, gas_limit, &args[0])?;
        execute(&reader, period, &[], &[call], Some(options))
    });

    let reader = query.clone();
    dispatcher.register_method("debug_traceTransaction", &[String], move |args| {
        trace_transaction(&reader, args[0].as_str().unwrap(), None)
    });
    let reader = query.clone();
    dispatcher.register_method("trace_replayTransaction", &[String, Array], move |args| {
        let options = Options::parse(&args[1])?;
        trace_transaction(&reader, args[0].as_str().unwrap(), Some(options))
    });

    dispatcher.register_method(
        "trace_replayBlockTransactions",
        &[String, Array],
        move |args| {
            let period = block_number(&query, args[0].as_str().unwrap())?;
            let options = Options::parse(&args[1])?;
            let count = query
                .transaction_count_by_block_number(period)
                .map_err(internal)?;
            let transactions = block_transactions(&query, period, count)?;
            if transactions.iter().all(TraceTransaction::is_transfer) {
                return Ok(Value::Array(Vec::new()));
            }
            execute(&query, period, &[], &transactions, Some(options))
        },
    );
}

fn block_number(query: &ProductionQueryClient, tag: &str) -> Result<u64, Error> {
    match tag {
        "" | "latest" | "pending" => query.final_chain_last_block_number().map_err(internal),
        "earliest" => Ok(0),
        _ => number(tag),
    }
}

fn transaction_hash(text: &str) -> Result<[u8; 32], Error> {
    let Some(digits) = text.strip_prefix("0x") else {
        return Ok(word(text)?.to_big_endian());
    };
    let start = digits.len().saturating_sub(64);
    let digits = digits
        .get(start..)
        .ok_or_else(|| internal("BadHexCharacter"))?;
    let bytes = bytes(digits).map_err(|_| internal("BadHexCharacter"))?;
    Ok(bytes.try_into().unwrap_or_default())
}

fn trace_transaction(
    query: &ProductionQueryClient,
    hash: &str,
    options: Option<Options>,
) -> Result<Value, Error> {
    let target = query
        .transaction_by_hash(transaction_hash(hash)?)
        .map_err(internal)?;
    if !target.found || !target.location_found {
        return Err(internal("Transaction not found"));
    }

    let period = target.block_number;
    let prefix = if options.is_some() {
        block_transactions(query, period, u64::from(target.transaction_index))?
    } else {
        Vec::new()
    };
    let target = TraceTransaction::from_finalized(&target)?;
    execute(query, period, &prefix, &[target], options)
}

fn block_transactions(
    query: &ProductionQueryClient,
    period: u64,
    count: u64,
) -> Result<Vec<TraceTransaction>, Error> {
    (0..count)
        .map(|index| {
            let transaction = query
                .transaction_by_block_number_and_index(period, index)
                .map_err(internal)?;
            if !transaction.found {
                return Err(internal("CONSENSUS_QUERY_DEBUG_BLOCK_TRANSACTION_MISSING"));
            }
            TraceTransaction::from_finalized(&transaction)
        })
        .collect()
}

impl Options {
    pub(super) fn parse(value: &Value) -> Result<Self, Error> {
        let items = value.as_array().unwrap();
        if items.is_empty() {
            return Err(internal("Invalid tracing params"));
        }
        let mut options = Self::default();
        for item in items {
            match json_string(item)?.as_ref() {
                "trace" => options.trace = true,
                "vmTrace" => options.vm_trace = true,
                _ => {}
            }
        }
        Ok(options)
    }
}

impl TraceTransaction {
    fn from_call(
        query: &ProductionQueryClient,
        period: u64,
        gas_limit: u64,
        params: &Value,
    ) -> Result<Self, Error> {
        if params.as_object().unwrap().is_empty() {
            return Ok(Self::default());
        }

        let sender = field(params, "from", trace_address)?.unwrap_or_default();
        let receiver = field(params, "to", |text| match text {
            "" | "0x" => Ok(None),
            _ => trace_address(text).map(Some),
        })?
        .flatten();
        let value = field(params, "value", word)?.unwrap_or_default();
        let gas = field(params, "gas", number)?.unwrap_or(gas_limit);
        let gas_price = field(params, "gasPrice", word)?.unwrap_or_default();
        let mut input = field(params, "data", bytes)?.unwrap_or_default();
        if let Some(code) = field(params, "code", bytes)? {
            input = code;
        }
        let nonce = match field(params, "nonce", word)? {
            Some(nonce) => nonce,
            None => {
                let nonce = query
                    .finalized_account(Some(period), sender.0)
                    .map_err(internal)?
                    .map(|account| account.nonce.to_bytes())
                    .unwrap_or_default();
                if nonce.len() > 32 {
                    return Err(internal("PRODUCTION_QUERY_ACCOUNT_EXCEEDS_U256"));
                }
                U256::from_big_endian(&nonce)
            }
        };
        Ok(Self {
            sender,
            gas_price,
            receiver,
            nonce,
            value,
            gas,
            input,
        })
    }

    fn from_finalized(view: &TransactionView) -> Result<Self, Error> {
        let transaction = if view.is_system {
            LegacyTransactionEnvelope::decode_system(&view.transaction_rlp)
        } else {
            LegacyTransactionEnvelope::decode(&view.transaction_rlp)
        }
        .map_err(internal)?;
        if transaction.hash.0 != view.hash {
            return Err(internal("CONSENSUS_QUERY_DEBUG_TRANSACTION_HASH_MISMATCH"));
        }
        Ok(Self {
            sender: transaction
                .sender
                .ok_or_else(|| internal("Invalid transaction signature"))?,
            gas_price: transaction.gas_price,
            receiver: transaction.receiver,
            nonce: transaction.nonce,
            value: transaction.value,
            gas: transaction.gas,
            input: transaction.data,
        })
    }

    fn is_transfer(&self) -> bool {
        self.receiver.is_some() && self.input.is_empty() && self.gas <= 22_000
    }

    fn append(&self, request: &mut RlpStream) {
        request.begin_list(7);
        request.append(&self.sender);
        request.append(&self.gas_price);
        if let Some(receiver) = self.receiver {
            request.append(&receiver);
        } else {
            request.append_empty_data();
        }
        request.append(&self.nonce);
        request.append(&self.value);
        request.append(&self.gas);
        request.append(&self.input);
    }
}

fn trace_address(text: &str) -> Result<H160, Error> {
    let invalid = || internal("Invalid account address");
    let address: [u8; 20] = bytes(text.strip_prefix("0x").unwrap_or(text))
        .map_err(|_| invalid())?
        .try_into()
        .map_err(|_| invalid())?;
    Ok(H160(address))
}

fn execute(
    query: &ProductionQueryClient,
    period: u64,
    prefix: &[TraceTransaction],
    targets: &[TraceTransaction],
    options: Option<Options>,
) -> Result<Value, Error> {
    let mut request = RlpStream::new_list(if options.is_some() { 3 } else { 2 });
    for sequence in [prefix, targets] {
        request.begin_list(sequence.len());
        for transaction in sequence {
            transaction.append(&mut request);
        }
    }
    if let Some(options) = options {
        request.begin_list(3);
        request.append(&options.vm_trace);
        request.append(&options.trace);
        request.append(&false);
    }
    let response = query
        .final_chain_structured_trace(period, &request.out())
        .map_err(internal)?;
    serde_json::from_slice(&response).map_err(internal)
}
