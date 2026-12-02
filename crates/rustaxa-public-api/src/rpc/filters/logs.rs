//! Reads canonical receipt logs from the native FinalChain query client.

use std::collections::BTreeSet;

use anyhow::{Result, ensure};
use ethereum_types::{Bloom, BloomInput};
use rustaxa_consensus::TransactionReceiptView;
use rustaxa_execution::ProductionQueryClient;
use serde_json::Value;

use crate::receipt::{LogEntry, decode_receipt};
use crate::rpc::block::format_log;

use super::LogFilter;

/// Decoded log rows for one committed block, in transaction and receipt order.
pub(crate) struct FinalizedLogs {
    period: u64,
    receipts: Vec<ReceiptLogs>,
}

struct ReceiptLogs {
    block_hash: [u8; 32],
    transaction_hash: [u8; 32],
    transaction_index: u32,
    logs: Vec<LogEntry>,
}

impl FinalizedLogs {
    /// Reads the logs of the observed block and validates their finalized
    /// location. An inconsistent receipt view or malformed RLP returns an error.
    pub(crate) fn read(query: &ProductionQueryClient, period: u64, hash: [u8; 32]) -> Result<Self> {
        Self::decode(
            query.transaction_receipts_by_block_number(period)?,
            period,
            Some(hash),
        )
    }

    /// Decodes native receipt views for one block. When present, the observed
    /// block hash must match each receipt location.
    pub(crate) fn decode(
        views: Vec<TransactionReceiptView>,
        period: u64,
        observed_hash: Option<[u8; 32]>,
    ) -> Result<Self> {
        let mut receipts = Vec::new();
        for view in views {
            ensure!(
                view.found
                    && view.block_number == period
                    && view.block_hash_found
                    && observed_hash.is_none_or(|hash| hash == view.block_hash),
                "FINALIZED_BLOCK_RECEIPT_QUERY_MISMATCH"
            );
            let logs = decode_receipt(&view.receipt_rlp)?.logs;
            if !logs.is_empty() {
                receipts.push(ReceiptLogs {
                    block_hash: view.block_hash,
                    transaction_hash: view.transaction_hash,
                    transaction_index: view.transaction_index,
                    logs,
                });
            }
        }
        Ok(Self { period, receipts })
    }

    /// Formats logs that match the criteria in legacy receipt order. The log
    /// index is its position in the transaction receipt.
    pub(crate) fn matching(&self, filter: &LogFilter) -> Vec<Value> {
        self.matching_rows(filter).collect()
    }

    /// Formats matching logs on demand so a listener can stop when its
    /// delivery queue fills.
    pub(crate) fn matching_rows<'a>(
        &'a self,
        filter: &'a LogFilter,
    ) -> impl Iterator<Item = Value> + 'a {
        let block_matches = filter.contains_period(self.period);
        self.receipts
            .iter()
            .filter(move |_| block_matches)
            .flat_map(move |receipt| {
                receipt
                    .logs
                    .iter()
                    .enumerate()
                    .filter(move |(_, log)| filter.matches(log))
                    .map(move |(index, log)| {
                        format_log(
                            log,
                            self.period,
                            &receipt.block_hash,
                            &receipt.transaction_hash,
                            receipt.transaction_index,
                            index,
                        )
                    })
            })
    }
}

pub(super) fn replay(query: &ProductionQueryClient, filter: &LogFilter) -> Result<Value> {
    let latest = query.final_chain_last_block_number()?;
    let end = filter.to.map_or(latest, |to| to.min(latest));
    let mut result = Vec::new();
    if filter.from > end {
        return Ok(Value::Array(result));
    }
    let mut append = |period| -> Result<()> {
        let views = query.transaction_receipts_by_block_number(period)?;
        result.extend(FinalizedLogs::decode(views, period, None)?.matching_rows(filter));
        Ok(())
    };
    match matching_blocks(filter, |bloom| {
        query.final_chain_blocks_with_bloom(bloom, filter.from, end)
    })? {
        Some(blocks) => blocks.into_iter().try_for_each(&mut append)?,
        None => (filter.from..=end).try_for_each(&mut append)?,
    }
    Ok(Value::Array(result))
}

pub(super) fn matching_blocks(
    filter: &LogFilter,
    mut query: impl FnMut([u8; 256]) -> Result<Vec<u64>>,
) -> Result<Option<BTreeSet<u64>>> {
    let mut candidates: Option<BTreeSet<u64>> = None;
    for options in filter.bloom_clauses() {
        // Union the alternatives and intersect the clauses. This yields the
        // same candidates as querying each combination of alternatives.
        let mut matching = BTreeSet::new();
        for option in options {
            matching.extend(query(Bloom::from(BloomInput::Raw(option)).0)?);
        }
        if let Some(candidates) = &mut candidates {
            candidates.retain(|period| matching.contains(period));
        } else {
            candidates = Some(matching);
        }
        if candidates.as_ref().is_some_and(BTreeSet::is_empty) {
            break;
        }
    }
    Ok(candidates)
}
