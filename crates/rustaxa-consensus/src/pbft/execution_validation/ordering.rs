//! Transaction order shared by PBFT execution and finalized period encoding.

use anyhow::{Context, Result};
use rustaxa_types::LegacyTransactionEnvelope;
use std::collections::HashMap;

/// Orders included transactions after duplicate hashes and finalized entries have been excluded.
/// If a sender's nonce decreases, emit all its transactions at its last occurrence in stable
/// nonce order. Other transactions keep their relative order. A missing sender is an error.
pub(crate) fn order_finalized_transactions(
    transactions: &mut Vec<LegacyTransactionEnvelope>,
) -> Result<()> {
    let mut previous = HashMap::new();
    let mut last_inverted = HashMap::new();
    for (index, tx) in transactions.iter().enumerate() {
        let sender = tx.sender.context("missing finalized transaction sender")?;
        if previous
            .insert(sender, tx.nonce)
            .is_some_and(|nonce| nonce > tx.nonce)
            || last_inverted.contains_key(&sender)
        {
            last_inverted.insert(sender, index);
        }
    }
    if last_inverted.is_empty() {
        return Ok(());
    }

    let mut pending = HashMap::new();
    let mut ordered = Vec::with_capacity(transactions.len());
    for (index, tx) in transactions.drain(..).enumerate() {
        let sender = tx.sender.expect("all senders were checked");
        if let Some(&last) = last_inverted.get(&sender) {
            let group = pending.entry(sender).or_insert_with(Vec::new);
            group.push(tx);
            if index == last {
                group.sort_by_key(|tx| tx.nonce);
                ordered.append(group);
            }
        } else {
            ordered.push(tx);
        }
    }
    *transactions = ordered;
    Ok(())
}
