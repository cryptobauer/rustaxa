//! Resolves exact DAG transaction payloads and plans their gas checks.

use std::collections::HashMap;

use super::*;

pub(in super::super) struct AttachedDagTransaction {
    transaction_rlp: Vec<u8>,
    declared_gas: u64,
}

impl AttachedDagTransaction {
    pub(in super::super) fn decode(bytes: &[u8]) -> Result<(H256, Self)> {
        let envelope = LegacyTransactionEnvelope::decode(bytes)?;
        Ok((
            envelope.hash,
            Self {
                transaction_rlp: envelope.rlp,
                declared_gas: envelope.gas,
            },
        ))
    }
}

pub(in super::super) fn resolve_dag_block_transaction_payloads(
    block_hashes: &[H256],
    supplied: &HashMap<H256, AttachedDagTransaction>,
    native: &HashMap<H256, Vec<u8>>,
) -> Vec<DagAddBlockTransactionPayload> {
    block_hashes
        .iter()
        .filter_map(|hash| {
            supplied
                .get(hash)
                .map(|attachment| &attachment.transaction_rlp)
                .or_else(|| native.get(hash))
                .map(|transaction_rlp| DagAddBlockTransactionPayload {
                    hash: *hash,
                    transaction_rlp: transaction_rlp.clone(),
                })
        })
        .collect()
}

/// Splits DAG verification gas work according to the legacy consensus rule.
///
/// Transactions whose declared gas is at most 200,000 contribute that exact
/// value. Only larger transactions cross the concrete-EVM estimation leaf.
/// The returned direct sum preserves checked arithmetic so malformed payloads
/// cannot wrap the consensus comparison.
pub(in super::super) fn plan_dag_verification_gas(
    transactions: &[DagAddBlockTransactionPayload],
    supplied: &HashMap<H256, AttachedDagTransaction>,
) -> Result<(u64, Vec<crate::DagGasEstimateInput>)> {
    const ESTIMATE_GAS_LIMIT: u64 = 200_000;
    let mut direct_gas = 0_u64;
    let mut estimates = Vec::new();
    for transaction in transactions {
        let gas = match supplied.get(&transaction.hash) {
            Some(attachment) if attachment.transaction_rlp == transaction.transaction_rlp => {
                attachment.declared_gas
            }
            _ => {
                LegacyTransactionEnvelope::decode(&transaction.transaction_rlp)
                    .context("DAG_BLOCK_INGRESS_GAS_TRANSACTION_DECODE")?
                    .gas
            }
        };
        if gas <= ESTIMATE_GAS_LIMIT {
            direct_gas = direct_gas
                .checked_add(gas)
                .context("DAG_BLOCK_INGRESS_GAS_OVERFLOW")?;
        } else {
            estimates.push(crate::DagGasEstimateInput {
                hash: transaction.hash.0,
                transaction_rlp: transaction.transaction_rlp.clone(),
            });
        }
    }
    Ok((direct_gas, estimates))
}
