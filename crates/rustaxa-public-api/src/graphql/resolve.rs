//! Maps schema fields to native owners and applies the legacy scalar formats.

use async_graphql::dynamic::{FieldValue, ResolverContext};
use async_graphql::{Error, Result, Value};
use rustaxa_consensus::ConsensusStatusView;
use rustaxa_execution::ProductionQueryClient;

mod account;
mod block;
mod dag;
mod transaction;

use super::{MaxPeerChainSize, SubmitTransaction};

const RANGE_LIMIT: u64 = 100;
type FieldResult = Result<Option<FieldValue<'static>>>;

pub(super) fn field(
    object: &str,
    name: &str,
    chain_id: u64,
    context: &ResolverContext<'_>,
) -> FieldResult {
    match object {
        "Query" => query_field(context, name, chain_id),
        "Mutation" if name == "sendRawTransaction" => submit(context),
        "Account" => account::field(context, name),
        "Block" => block::field(context, name),
        "DagBlock" => dag::field(context, name),
        "Transaction" => transaction::field(context, name),
        "Log" => transaction::log_field(context, name),
        "CurrentState" => {
            let status = context
                .parent_value
                .try_downcast_ref::<ConsensusStatusView>()?;
            match name {
                "finalBlock" => scalar(status.final_block_number),
                "dagBlockLevel" => scalar(status.latest_dag_level),
                "dagBlockPeriod" => scalar(status.latest_dag_period),
                _ => unavailable(object, name),
            }
        }
        "SyncState" => match name {
            "startingBlock" => scalar(0),
            "currentBlock" => scalar(read(query(context)?.final_chain_last_block_number())?),
            "highestBlock" => {
                let max_peer_chain_size = context.data::<Box<MaxPeerChainSize>>()?;
                scalar(max_peer_chain_size().map_or(Value::Null, Value::from))
            }
            "pulledStates" | "knownStates" => Ok(None),
            _ => unavailable(object, name),
        },
        _ => unavailable(object, name),
    }
}

fn query_field(context: &ResolverContext<'_>, name: &str, chain_id: u64) -> FieldResult {
    if name == "chainID" {
        return scalar(format!("{chain_id:#x}"));
    }

    let query = query(context)?;
    match name {
        "block" => block::lookup(context, query),
        "blocks" => block::range(context, query),
        "transaction" => {
            let hash = fixed_hex(context.args.try_get("hash")?.string()?)?;
            transaction::object(read(query.transaction_by_hash(hash))?)
        }
        "account" => account::object(
            fixed_hex(context.args.try_get("address")?.string()?)?,
            optional_long(context, "block")?.map(|number| number as u64),
        ),
        "gasPrice" => scalar(quantity(
            &read(query.transaction_pool_status())?.gas_price_bid,
        )),
        "syncing" => owned(()),
        "dagBlock" => dag::lookup(context, query),
        "dagBlocks" => dag::range(context, query),
        "periodDagBlocks" => dag::period(context, query),
        "nodeState" => owned(read(query.consensus_status())?),
        _ => unavailable("Query", name),
    }
}

fn submit(context: &ResolverContext<'_>) -> FieldResult {
    let data = context.args.try_get("data")?;
    let data = data.string()?;
    let transaction = read(hex::decode(data.strip_prefix("0x").unwrap_or(data)))?;
    if transaction.is_empty() {
        return Err(Error::new(
            "Throw location unknown (consider using BOOST_THROW_EXCEPTION)\nDynamic exception type: taraxa::util::InvalidEncodingSize\n",
        ));
    }
    let submit = context.data::<Box<SubmitTransaction>>()?;
    let hash = submit(&transaction).map_err(|message| {
        Error::new(format!(
            "Transaction is rejected.\nRLP: {}\nReason: {message}",
            prefixed(&transaction)
        ))
    })?;
    scalar(prefixed(&hash))
}

fn query<'a>(context: &'a ResolverContext<'_>) -> Result<&'a ProductionQueryClient> {
    context.data::<ProductionQueryClient>()
}

fn unavailable(object: &str, name: &str) -> FieldResult {
    Err(Error::new(format!(
        "GraphQL field {object}.{name} is unavailable"
    )))
}

fn optional_long(context: &ResolverContext<'_>, name: &str) -> Result<Option<i64>> {
    context
        .args
        .get(name)
        .filter(|value| !value.is_null())
        .map(|value| {
            value
                .i64()
                .map_err(|_| Error::new("Invalid call to Value::get for IntType"))
        })
        .transpose()
}

fn fixed_hex<const N: usize>(text: &str) -> Result<[u8; N]> {
    let data = text.strip_prefix("0x").unwrap_or(text);
    let mut result = [0; N];
    if data.len() == N * 2 {
        read(hex::decode_to_slice(data, &mut result))?;
    }
    Ok(result)
}

fn hex_arg<const N: usize>(context: &ResolverContext<'_>, name: &str) -> Result<Option<[u8; N]>> {
    context
        .args
        .get(name)
        .filter(|value| !value.is_null())
        .map(|value| fixed_hex(value.string()?))
        .transpose()
}

fn scalar(value: impl Into<Value>) -> FieldResult {
    Ok(Some(FieldValue::value(value.into())))
}

fn owned(value: impl Send + Sync + 'static) -> FieldResult {
    Ok(Some(FieldValue::owned_any(value)))
}

fn list(values: impl IntoIterator<Item = FieldValue<'static>>) -> FieldResult {
    Ok(Some(FieldValue::list(values)))
}

fn read<T>(value: std::result::Result<T, impl std::fmt::Display>) -> Result<T> {
    value.map_err(|error| Error::new(error.to_string()))
}

fn prefixed(bytes: &[u8]) -> String {
    format!("0x{}", hex::encode(bytes))
}

fn quantity(bytes: &[u8]) -> String {
    let digits = hex::encode(bytes);
    let digits = digits.trim_start_matches('0');
    if digits.is_empty() {
        "0x0".to_owned()
    } else {
        format!("0x{digits}")
    }
}
