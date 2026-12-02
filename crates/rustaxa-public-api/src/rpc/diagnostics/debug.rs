//! Diagnostic reads over finalized consensus and execution data.

use ethereum_types::{H256, U256};
use rustaxa_consensus::PbftPeriodCertVotesView;
use rustaxa_execution::ProductionQueryClient;
use serde_json::{Value, json};

use super::super::account::parameters::number;
use super::super::block::format_receipt_with_transaction;
use super::super::taraxa::dag_block_json;
use super::super::{Dispatcher, Error, ParameterType};
use super::{internal, invalid_params};

impl Dispatcher {
    /// Registers the Debug queries and execution tracing methods. Call this only
    /// when Debug RPC is enabled. The gas limit supplies the trace call default.
    pub fn register_debug_methods(&mut self, query: ProductionQueryClient, gas_limit: u64) {
        for (method, read) in [
            (
                "debug_getPreviousBlockCertVotes",
                previous_block_cert_votes as PeriodRead,
            ),
            (
                "debug_getPeriodTransactionsWithReceipts",
                period_transactions,
            ),
            ("debug_getPeriodDagBlocks", period_dag_blocks),
            ("debug_dposValidatorTotalStakes", validator_total_stakes),
            ("debug_dposTotalAmountDelegated", total_amount_delegated),
        ] {
            let query = query.clone();
            self.register_method(method, &[ParameterType::String], move |args| {
                let result =
                    number(args[0].as_str().unwrap()).and_then(|period| read(&query, period));
                result.map_err(|_| invalid_params())
            });
        }
        super::trace::register(self, query, gas_limit);
    }
}

type PeriodRead = fn(&ProductionQueryClient, u64) -> Result<Value, Error>;

fn previous_block_cert_votes(query: &ProductionQueryClient, period: u64) -> Result<Value, Error> {
    let bundle = query
        .pbft_previous_block_cert_votes_by_period(period)
        .map_err(internal)?;
    if !bundle.found {
        return Ok(json!({}));
    }
    let total = query
        .final_chain_dpos_eligible_total_vote_count(bundle.certified_period.wrapping_sub(1))
        .map_err(internal)?;
    previous_cert_votes_json(bundle, total).map_err(internal)
}

/// Encodes previous block certificate votes in stored order. The caller
/// supplies the eligible vote count from the checkpoint before certification.
/// If a stored vote cannot recover its voter or signature, the error propagates.
pub fn previous_cert_votes_json(
    bundle: PbftPeriodCertVotesView,
    total: u64,
) -> anyhow::Result<Value> {
    let block_hash = H256(bundle.block_hash);
    let mut votes = Vec::with_capacity(bundle.votes.len());
    for vote in bundle.votes {
        let (voter, signature) = vote.voter_and_signature()?;
        votes.push(json!({
            "block_hash": block_hash,
            "hash": rustaxa_types::keccak256(&vote.vote_rlp),
            "signature": signature,
            "voter": voter,
        }));
    }
    Ok(json!({"total_votes_count": total, "round": bundle.round, "votes": votes}))
}

fn period_transactions(query: &ProductionQueryClient, period: u64) -> Result<Value, Error> {
    let views = query
        .transaction_receipts_by_block_number(period)
        .map_err(internal)?;
    let mut transactions = Vec::with_capacity(views.len());
    for view in views {
        let (receipt, mut transaction) = format_receipt_with_transaction(&view)?;
        let Value::Object(receipt) = receipt else {
            return Err(internal("CONSENSUS_QUERY_DEBUG_RECEIPT_MISSING"));
        };
        let Some(transaction_fields) = transaction.as_object_mut() else {
            return Err(internal(
                "CONSENSUS_QUERY_DEBUG_RECEIPT_TRANSACTION_MISSING",
            ));
        };
        transaction_fields.extend(
            receipt
                .into_iter()
                .filter(|(key, _)| key != "transactionHash"),
        );
        transactions.push(transaction);
    }
    Ok(Value::Array(transactions))
}

fn period_dag_blocks(query: &ProductionQueryClient, period: u64) -> Result<Value, Error> {
    let blocks = query
        .finalized_dag_blocks_by_period(period)
        .map_err(internal)?;
    let period = format!("0x{period:x}");
    Ok(Value::Array(
        blocks
            .iter()
            .map(|block| {
                let mut value = dag_block_json(block);
                value["period"] = Value::String(period.clone());
                value
            })
            .collect(),
    ))
}

fn validator_total_stakes(query: &ProductionQueryClient, period: u64) -> Result<Value, Error> {
    let stakes = query
        .final_chain_dpos_validators_total_stakes(period)
        .map_err(internal)?;
    Ok(Value::Array(
        stakes
            .into_iter()
            .map(|stake| {
                json!({
                    "address": format!("0x{}", hex::encode(stake.address)),
                    "total_stake": U256::from_big_endian(&stake.stake).to_string(),
                })
            })
            .collect(),
    ))
}

fn total_amount_delegated(query: &ProductionQueryClient, period: u64) -> Result<Value, Error> {
    let amount = query
        .final_chain_dpos_total_amount_delegated(period)
        .map_err(internal)?;
    Ok(Value::String(format!(
        "0x{:x}",
        U256::from_big_endian(&amount)
    )))
}
