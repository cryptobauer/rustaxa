//! Expand a finalized block without restarting both RLP lists at every index.

use super::*;

impl ConsensusQueryApi {
    /// Reads regular and then system receipts from one finalized period.
    /// Unknown blocks give an empty result. Missing payloads or receipts in
    /// a known block are storage errors. Missing positions use the legacy
    /// hash index, as for an individual receipt lookup.
    pub fn transaction_receipts_by_block_number(
        &self,
        number: u64,
    ) -> Result<Vec<TransactionReceiptView>> {
        let Some(block) = self.storage.final_chain().block_hash_by_number(number)? else {
            return Ok(Vec::new());
        };
        self.storage
            .transaction()
            .with_period_transactions(number, |transactions| {
                // Count and validate system hashes before decoding the block hash,
                // as in the public count followed by indexed lookups.
                let regular = transactions.item_count()?;
                let systems = self.system_transaction_hashes(number)?;
                let total = regular
                    .checked_add(systems.len())
                    .context("CONSENSUS_QUERY_TRANSACTION_COUNT_OVERFLOW")?;
                if total == 0 {
                    return Ok(Vec::new());
                }
                let block = h256_bytes(&block)
                    .context("CONSENSUS_QUERY_TRANSACTION_INDEX_BLOCK_HASH")?
                    .0;
                let mut rows = (0..total).map(|index| -> Result<TransactionView> {
                    let position = u32::try_from(index)
                        .context("CONSENSUS_QUERY_BLOCK_RECEIPT_TRANSACTION_MISSING")?;
                    let (hash, bytes) = if index < regular {
                        let tx = transactions
                            .at(index)
                            .context("CONSENSUS_QUERY_TRANSACTION_INDEX_PAYLOAD")?;
                        (keccak256(tx.as_raw()), tx.as_raw().to_vec())
                    } else {
                        let hash = systems[index - regular];
                        (hash, self.verified_system_transaction(hash)?)
                    };
                    Ok(TransactionView::finalized(
                        number,
                        block,
                        position,
                        index >= regular,
                        hash.0,
                        bytes,
                    ))
                });
                // Validate the first payload before reading the receipt row. Do
                // not validate later system payloads before earlier receipt errors.
                let first = rows
                    .next()
                    .context("CONSENSUS_QUERY_BLOCK_RECEIPT_TRANSACTION_MISSING")??;
                let row = self
                    .storage
                    .period()
                    .receipt_row(number)
                    .context("CONSENSUS_QUERY_TRANSACTION_RECEIPT_BY_PERIOD")?;
                let bytes = row.as_ref().map(AsRef::as_ref).unwrap_or_default();
                let list = Rlp::new(bytes);
                // On malformed framing, the legacy counted decoder can
                // observe trailing bytes differently at each position. Use
                // the original lookup in that case, with a fresh decoder.
                let framed = bytes.is_empty()
                    || (list.is_list()
                        && list
                            .payload_info()
                            .is_ok_and(|info| info.total() == bytes.len()));
                let mut items = list.iter().fuse();
                let mut output = Vec::with_capacity(total);
                for row in std::iter::once(Ok(first)).chain(rows) {
                    let tx = row?;
                    let view = if framed {
                        self.receipt_view(tx, items.next().map(|item| item.as_raw().to_vec()))?
                    } else {
                        self.transaction_receipt_for_transaction(tx)?
                    };
                    anyhow::ensure!(view.found, "CONSENSUS_QUERY_BLOCK_RECEIPT_MISSING");
                    output.push(view);
                }
                Ok(output)
            })
    }
}
