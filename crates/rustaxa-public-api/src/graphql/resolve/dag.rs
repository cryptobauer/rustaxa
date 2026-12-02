//! Resolves DAG block details and iterates levels in the requested direction.

use async_graphql::dynamic::{FieldValue, ResolverContext};
use rustaxa_consensus::DagBlockView;
use rustaxa_execution::ProductionQueryClient;

use super::{
    FieldResult, RANGE_LIMIT, account, hex_arg, list, optional_long, owned, prefixed, query, read,
    scalar, transaction, unavailable,
};

pub(super) fn lookup(context: &ResolverContext<'_>, query: &ProductionQueryClient) -> FieldResult {
    let block = match hex_arg(context, "hash")? {
        Some(hash) if hash == [0; 32] => None,
        Some(hash) => Some(read(query.dag_block_by_hash(hash))?),
        None => {
            let level = read(query.consensus_status())?.latest_dag_level;
            read(query.dag_blocks_by_level(level, 1))?
                .into_iter()
                .next()
        }
    };
    match block.filter(|block| block.found) {
        Some(block) => owned(block),
        None => Ok(None),
    }
}

pub(super) fn range(context: &ResolverContext<'_>, query: &ProductionQueryClient) -> FieldResult {
    let latest = read(query.consensus_status())?.latest_dag_level;
    let level = optional_long(context, "dagLevel")?.map_or(latest, i64::cast_unsigned);
    if level > latest {
        return list([]);
    }
    let count = optional_long(context, "count")?.map_or(0, |count| {
        count.cast_unsigned().min(RANGE_LIMIT.cast_unsigned())
    });
    let reverse = context
        .args
        .get("reverse")
        .filter(|value| !value.is_null())
        .map(|value| value.boolean())
        .transpose()?
        .unwrap_or(false);
    let mut blocks = read(query.dag_blocks_by_level(level, 1))?;
    let mut level = level;
    while (blocks.len() as u64) < count {
        let next = if reverse {
            level.checked_sub(1)
        } else {
            level.checked_add(1).filter(|next| *next <= latest)
        };
        let Some(next) = next else { break };
        level = next;
        blocks.extend(read(query.dag_blocks_by_level(level, 1))?);
    }
    list(blocks.into_iter().map(FieldValue::owned_any))
}

pub(super) fn period(context: &ResolverContext<'_>, query: &ProductionQueryClient) -> FieldResult {
    // The deployed resolver uses period zero when no argument is supplied.
    let number = optional_long(context, "period")?
        .unwrap_or_default()
        .cast_unsigned();
    list(
        read(query.finalized_dag_blocks_by_period(number))?
            .into_iter()
            .map(FieldValue::owned_any),
    )
}

pub(super) fn field(context: &ResolverContext<'_>, name: &str) -> FieldResult {
    let dag = context.parent_value.try_downcast_ref::<DagBlockView>()?;
    let period = dag.finalized_period_found.then_some(dag.finalized_period);
    match name {
        "hash" => scalar(hex::encode(dag.hash)),
        "pivot" => scalar(hex::encode(dag.pivot)),
        "tips" => list(
            dag.tips
                .iter()
                .map(|tip| FieldValue::value(hex::encode(tip))),
        ),
        "level" => scalar(dag.level),
        "pbftPeriod" => match period {
            Some(period) => scalar(period),
            None => Ok(None),
        },
        "author" => account::object(dag.sender, period),
        "timestamp" => scalar(dag.timestamp),
        "signature" => scalar(prefixed(&dag.signature)),
        "vdf" => scalar(dag.vdf_difficulty),
        "transactionCount" => scalar(dag.transactions.len()),
        "transactions" => {
            let query = query(context)?;
            let mut transactions = Vec::with_capacity(dag.transactions.len());
            for hash in &dag.transactions {
                let Some(transaction) =
                    transaction::object(read(query.transaction_by_hash(*hash))?)?
                else {
                    return Ok(None);
                };
                transactions.push(transaction);
            }
            list(transactions)
        }
        _ => unavailable("DagBlock", name),
    }
}
