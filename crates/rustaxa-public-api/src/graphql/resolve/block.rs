//! Resolves finalized blocks, their accounts, and canonically ordered transactions.

use async_graphql::dynamic::ResolverContext;
use async_graphql::{Error, Value};
use rustaxa_consensus::FinalChainBlockView;
use rustaxa_execution::ProductionQueryClient;

use super::{
    FieldResult, RANGE_LIMIT, account, fixed_hex, hex_arg, list, optional_long, owned, query, read,
    scalar, transaction, unavailable,
};

const OMMER_HASH: &str = "1dcc4de8dec75d7aab85b567b6ccd41ad312451b948a7413f0a142fd40d49347";

pub(super) fn lookup(context: &ResolverContext<'_>, query: &ProductionQueryClient) -> FieldResult {
    if let Some(number) = optional_long(context, "number")? {
        return match u64::try_from(number) {
            Ok(number) => by_number(query, number),
            Err(_) => Ok(None),
        };
    }
    if let Some(hash) = hex_arg(context, "hash")? {
        let lookup = read(query.final_chain_block_number_by_hash(hash))?;
        return if lookup.found {
            by_number(query, lookup.value)
        } else {
            Ok(None)
        };
    }
    by_number(query, read(query.final_chain_last_block_number())?)
}

pub(super) fn by_number(query: &ProductionQueryClient, number: u64) -> FieldResult {
    let view = read(query.final_chain_block_by_number(number))?;
    if view.found && (number == 0 || view.has_pbft_hash) {
        owned(view)
    } else {
        Ok(None)
    }
}

pub(super) fn range(context: &ResolverContext<'_>, query: &ProductionQueryClient) -> FieldResult {
    let from =
        optional_long(context, "from")?.ok_or_else(|| Error::new("Missing block range start"))?;
    let to = optional_long(context, "to")?.unwrap_or_else(|| from.saturating_add(RANGE_LIMIT));
    let (start, stop) = (from.min(to), from.max(to));
    let latest = read(query.final_chain_last_block_number())?;
    let stop = stop.min(start.saturating_add(RANGE_LIMIT));
    let last = u64::try_from(stop).ok().map(|stop| stop.min(latest));

    let mut blocks = Vec::new();
    if let Some(last) = last {
        for number in u64::try_from(start).unwrap_or_default()..=last {
            blocks.push(match by_number(query, number)? {
                Some(block) => block,
                None => crate::graphql::compatibility::missing_block(context, blocks.len()),
            });
        }
    }
    list(blocks)
}

pub(super) fn field(context: &ResolverContext<'_>, name: &str) -> FieldResult {
    let block = context
        .parent_value
        .try_downcast_ref::<FinalChainBlockView>()?;
    let query = query(context)?;
    match name {
        "number" => scalar(block.number),
        "hash" => scalar(hex::encode(block.hash)),
        "pbftHash" => scalar(hex::encode(block.pbft_block_hash)),
        "parent" => match block.number.checked_sub(1) {
            Some(number) => by_number(query, number),
            None => Ok(None),
        },
        "nonce" => scalar("0000000000000000"),
        "transactionsRoot" => scalar(hex::encode(block.transactions_root)),
        "transactionCount" => scalar(read(query.transaction_count_by_block_number(block.number))?),
        "stateRoot" => scalar(hex::encode(block.state_root)),
        "receiptsRoot" => scalar(hex::encode(block.receipts_root)),
        "miner" => account::object(
            block.author,
            optional_long(context, "block")?.map(i64::cast_unsigned),
        ),
        // The deployed GraphQL block projection leaves these header fields at their defaults.
        "extraData" => scalar(""),
        "gasLimit" | "timestamp" => scalar(0),
        #[allow(
            clippy::cast_possible_truncation,
            reason = "The deployed GraphQL block projection returns the low 32 bits as an Int."
        )]
        "gasUsed" => scalar(block.gas_used as i32),
        "logsBloom" => scalar(hex::encode(&block.log_bloom)),
        "mixHash" => scalar(hex::encode([0; 32])),
        "difficulty" | "totalDifficulty" => scalar("0"),
        "ommerCount" | "ommers" | "ommerAt" | "call" => Ok(None),
        "ommerHash" => scalar(OMMER_HASH),
        "transactions" => transactions(query, block.number),
        "transactionAt" => match u64::try_from(context.args.try_get("index")?.i64()?) {
            Ok(index) => transaction::object(read(
                query.transaction_by_block_number_and_index(block.number, index),
            )?),
            Err(_) => Ok(None),
        },
        "logs" => scalar(Value::List(Vec::new())),
        "account" => account::object(
            fixed_hex(context.args.try_get("address")?.string()?)?,
            Some(block.number),
        ),
        "estimateGas" => scalar(0),
        _ => unavailable("Block", name),
    }
}

fn transactions(query: &ProductionQueryClient, number: u64) -> FieldResult {
    let views = read(query.transactions_by_block_number(number))?;
    if views.is_empty() {
        return Ok(None);
    }
    let mut transactions = Vec::with_capacity(views.len());
    for view in views {
        let Some(transaction) = transaction::object(view)? else {
            return Ok(None);
        };
        transactions.push(transaction);
    }
    list(transactions)
}
