//! Resolves exact DAG transaction payloads and plans their gas checks.

use std::collections::HashMap;

use super::*;

pub(in super::super) fn resolve_dag_block_transaction_payloads(
    block_hashes: &[H256],
    supplied: &HashMap<H256, DecodedDagTransaction>,
    native: &HashMap<H256, Vec<u8>>,
) -> Vec<DagAddBlockTransactionPayload> {
    block_hashes
        .iter()
        .filter_map(|hash| {
            supplied
                .get(hash)
                .map(DecodedDagTransaction::transaction_rlp)
                .or_else(|| native.get(hash).map(Vec::as_slice))
                .map(|transaction_rlp| DagAddBlockTransactionPayload {
                    hash: *hash,
                    transaction_rlp: transaction_rlp.to_vec(),
                })
        })
        .collect()
}

pub(in super::super) struct DagVerificationGasPlan<'a> {
    pub(in super::super) direct_gas: u64,
    pub(in super::super) estimate_requests: Vec<crate::DagGasEstimateInput>,
    pub(in super::super) decoded_transactions: Vec<Cow<'a, DecodedDagTransaction>>,
}

/// Splits DAG verification gas work according to the legacy consensus rule.
///
/// Transactions whose declared gas is at most 200,000 contribute that exact
/// value. Only larger transactions cross the concrete-EVM estimation leaf.
/// The returned direct sum preserves checked arithmetic so malformed payloads
/// cannot wrap the consensus comparison.
pub(in super::super) fn plan_dag_verification_gas<'a>(
    transactions: &[DagAddBlockTransactionPayload],
    supplied: &'a HashMap<H256, DecodedDagTransaction>,
    mut decode_native: impl FnMut(&[u8]) -> Result<DecodedDagTransaction>,
) -> Result<DagVerificationGasPlan<'a>> {
    const ESTIMATE_GAS_LIMIT: u64 = 200_000;
    let mut direct_gas = 0_u64;
    let mut estimate_requests = Vec::new();
    let mut decoded_transactions = Vec::with_capacity(transactions.len());
    for transaction in transactions {
        let decoded = match supplied.get(&transaction.hash) {
            Some(attachment)
                if attachment.transaction_rlp() == transaction.transaction_rlp.as_slice() =>
            {
                Cow::Borrowed(attachment)
            }
            _ => Cow::Owned(
                decode_native(&transaction.transaction_rlp)
                    .context("DAG_BLOCK_INGRESS_GAS_TRANSACTION_DECODE")?,
            ),
        };
        let gas = decoded.gas();
        decoded_transactions.push(decoded);
        if gas <= ESTIMATE_GAS_LIMIT {
            direct_gas = direct_gas
                .checked_add(gas)
                .context("DAG_BLOCK_INGRESS_GAS_OVERFLOW")?;
        } else {
            estimate_requests.push(crate::DagGasEstimateInput {
                hash: transaction.hash.0,
                transaction_rlp: transaction.transaction_rlp.clone(),
            });
        }
    }
    Ok(DagVerificationGasPlan {
        direct_gas,
        estimate_requests,
        decoded_transactions,
    })
}
