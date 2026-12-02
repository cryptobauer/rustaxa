//! Reads canonical transactions, indexes, and receipts.

use super::*;
use std::borrow::Cow;

impl TransactionView {
    fn finalized(
        block_number: u64,
        block_hash: [u8; 32],
        transaction_index: u32,
        is_system: bool,
        hash: [u8; 32],
        transaction_rlp: Vec<u8>,
    ) -> Self {
        Self {
            found: true,
            hash,
            location_found: true,
            block_number,
            transaction_index,
            is_system,
            block_hash_found: true,
            block_hash,
            transaction_rlp,
            source: if is_system {
                STORED_TRANSACTION_SOURCE_FINALIZED_SYSTEM
            } else {
                STORED_TRANSACTION_SOURCE_FINALIZED_REGULAR
            },
        }
    }
}

impl ConsensusQueryApi {
    fn transaction_location_view(
        &self,
        location: rustaxa_storage::StoredTransactionLocation,
    ) -> Result<TransactionLocationView> {
        let rustaxa_storage::StoredTransactionLocation {
            period,
            position,
            is_system,
        } = location;
        let block_hash = self
            .storage
            .final_chain()
            .block_hash_by_number(period)?
            .map(|bytes| h256_bytes(&bytes).map(Into::into))
            .transpose()
            .context("CONSENSUS_QUERY_TRANSACTION_BLOCK_HASH")?;
        Ok(TransactionLocationView {
            period,
            position,
            is_system,
            block_hash,
        })
    }

    fn receipt_by_period_position(&self, period: u64, position: u32) -> Result<Option<Vec<u8>>> {
        let receipts_rlp = self.storage.period().receipt(period)?;
        if receipts_rlp.is_empty() {
            return Ok(None);
        }
        let receipts = Rlp::new(&receipts_rlp);
        if position as usize >= receipts.item_count()? {
            return Ok(None);
        }
        Ok(Some(receipts.at(position as usize)?.as_raw().to_vec()))
    }

    /// Returns a public transaction view by transaction hash.
    ///
    /// The query uses the Rust-owned transaction storage lookup rules shared
    /// with `TransactionManager`: pending non-finalized payloads take
    /// precedence, finalized regular transactions are loaded from period data,
    /// and finalized system transactions are loaded from system-transaction
    /// storage. The method returns canonical bytes and a source code only; it
    /// does not materialize legacy C++ transaction objects or read receipts.
    pub fn transaction_by_hash(&self, hash: [u8; 32]) -> Result<TransactionView> {
        let requested_hash = H256::from(hash);
        let (lookup, mut location) = crate::transaction::storage::load_stored_transaction(
            &self.storage,
            StoredTransactionLookupRequest {
                input_index: 0,
                hash: requested_hash,
            },
        )
        .context("CONSENSUS_QUERY_TRANSACTION_LOOKUP")?;
        if lookup.source == STORED_TRANSACTION_SOURCE_PENDING {
            location = self
                .storage
                .transaction()
                .location_rlp(requested_hash)?
                .map(|bytes| {
                    crate::transaction::storage::decode_location(
                        &bytes,
                        "CONSENSUS_QUERY_TRANSACTION_LOCATION",
                    )
                })
                .transpose()?;
        }
        let location = location
            .map(|location| self.transaction_location_view(location))
            .transpose()?;
        let (
            location_found,
            block_number,
            transaction_index,
            is_system,
            block_hash_found,
            block_hash,
        ) = match location {
            Some(location) => (
                true,
                location.period,
                location.position,
                location.is_system,
                location.block_hash.is_some(),
                location.block_hash.unwrap_or_default(),
            ),
            None => (false, 0, 0, false, false, [0; 32]),
        };

        Ok(TransactionView {
            found: lookup.found,
            hash,
            source: lookup.source,
            location_found,
            block_number,
            transaction_index,
            is_system,
            block_hash_found,
            block_hash,
            transaction_rlp: lookup.tx_rlp,
        })
    }

    /// Returns a public transaction view by finalized block number and index.
    ///
    /// Unknown blocks and out-of-range indexes return `found == false`,
    /// matching ETH RPC null-result behavior. The query reads Rust-owned
    /// FinalChain block-hash and period-data rows, computes the canonical
    /// transaction hash from the stored transaction bytes, and returns the same
    /// location-aware DTO as hash lookup without materializing C++ objects.
    pub fn transaction_by_block_number_and_index(
        &self,
        block_number: u64,
        transaction_index: u64,
    ) -> Result<TransactionView> {
        let Some(block_hash_bytes) = self
            .storage
            .final_chain()
            .block_hash_by_number(block_number)?
        else {
            return Ok(TransactionView::default());
        };
        let block_hash = h256_bytes(&block_hash_bytes)
            .context("CONSENSUS_QUERY_TRANSACTION_INDEX_BLOCK_HASH")?;
        if transaction_index > u64::from(u32::MAX) {
            return Ok(TransactionView::default());
        }
        let transaction_index = transaction_index as u32;
        let regular_count = self.storage.transaction().count(block_number)?;
        let system_hashes = self.system_transaction_hashes(block_number)?;
        let total_count = regular_count
            .checked_add(system_hashes.len() as u64)
            .context("CONSENSUS_QUERY_TRANSACTION_COUNT_OVERFLOW")?;
        if u64::from(transaction_index) >= total_count {
            return Ok(TransactionView::default());
        }
        let (hash, is_system, transaction_rlp) = if u64::from(transaction_index) < regular_count {
            let Some(transaction_rlp) = self
                .storage
                .transaction()
                .by_period_position_rlp(block_number, transaction_index)
                .context("CONSENSUS_QUERY_TRANSACTION_INDEX_PAYLOAD")?
            else {
                return Ok(TransactionView::default());
            };
            (keccak256(&transaction_rlp).0, false, transaction_rlp)
        } else {
            let system_position = usize::try_from(u64::from(transaction_index) - regular_count)
                .context("CONSENSUS_QUERY_SYSTEM_TRANSACTION_INDEX")?;
            let hash = *system_hashes
                .get(system_position)
                .context("CONSENSUS_QUERY_SYSTEM_TRANSACTION_HASH_INDEX")?;
            let transaction_rlp = self.verified_system_transaction(hash)?;
            (hash.0, true, transaction_rlp)
        };

        Ok(TransactionView::finalized(
            block_number,
            block_hash.0,
            transaction_index,
            is_system,
            hash,
            transaction_rlp,
        ))
    }

    fn verified_system_transaction(&self, hash: H256) -> Result<Vec<u8>> {
        let payload = self
            .storage
            .transaction()
            .system_rlp(hash)
            .context("CONSENSUS_QUERY_SYSTEM_TRANSACTION_PAYLOAD")?
            .context("CONSENSUS_QUERY_SYSTEM_TRANSACTION_MISSING")?;
        anyhow::ensure!(
            keccak256(&payload) == hash,
            "CONSENSUS_QUERY_SYSTEM_TRANSACTION_HASH_MISMATCH"
        );
        Ok(payload)
    }

    /// Lists regular transactions followed by system transactions. Unknown blocks yield an empty list.
    pub fn transactions_by_block_number(&self, number: u64) -> Result<Vec<TransactionView>> {
        self.map_block_transactions(number, |block_hash, index, is_system, hash, bytes| {
            TransactionView::finalized(
                number,
                block_hash,
                index,
                is_system,
                hash,
                bytes.into_owned(),
            )
        })
    }

    /// Lists verified transaction hashes in the same order as the full block query.
    pub fn transaction_hashes_by_block_number(&self, number: u64) -> Result<Vec<[u8; 32]>> {
        self.map_block_transactions(number, |_, _, _, hash, _| hash)
    }

    fn map_block_transactions<T>(
        &self,
        number: u64,
        mut project: impl FnMut([u8; 32], u32, bool, [u8; 32], Cow<'_, [u8]>) -> T,
    ) -> Result<Vec<T>> {
        let Some(block_hash) = self.storage.final_chain().block_hash_by_number(number)? else {
            return Ok(Vec::new());
        };
        let block_hash = h256_bytes(&block_hash)
            .context("CONSENSUS_QUERY_TRANSACTION_INDEX_BLOCK_HASH")?
            .0;
        let mut index = 0u64;
        let mut append = |system, hash, bytes: Cow<'_, [u8]>| -> Result<T> {
            let position =
                u32::try_from(index).context("CONSENSUS_QUERY_TRANSACTION_INDEX_OVERFLOW")?;
            index += 1;
            Ok(project(block_hash, position, system, hash, bytes))
        };
        let mut result = self
            .storage
            .transaction()
            .map_period_transactions(number, |bytes| {
                append(false, keccak256(bytes).0, Cow::Borrowed(bytes))
            })?;
        for hash in self.system_transaction_hashes(number)? {
            let bytes = self.verified_system_transaction(hash)?;
            result.push(append(true, hash.0, Cow::Owned(bytes))?);
        }
        Ok(result)
    }

    /// Returns a public transaction view by finalized block hash and index.
    ///
    /// The block-hash index is resolved inside the query facade so ETH RPC
    /// callers do not need to ask `FinalChain` for block-number translation in
    /// Rust mode. Missing hash rows, inconsistent hash/number indexes, and
    /// out-of-range transaction indexes return `found == false`.
    pub fn transaction_by_block_hash_and_index(
        &self,
        block_hash: [u8; 32],
        transaction_index: u64,
    ) -> Result<TransactionView> {
        let Some(block_number_bytes) = self
            .storage
            .final_chain()
            .block_number_by_hash(H256::from(block_hash))?
        else {
            return Ok(TransactionView::default());
        };
        let block_number = decode_u64_le(
            &block_number_bytes,
            "CONSENSUS_QUERY_TRANSACTION_INDEX_BLOCK_NUMBER",
        )?;
        let view = self.transaction_by_block_number_and_index(block_number, transaction_index)?;
        if view.found && view.block_hash != block_hash {
            return Ok(TransactionView::default());
        }
        Ok(view)
    }

    /// Returns the finalized transaction count for a block number.
    ///
    /// Unknown blocks return zero, matching ETH RPC transaction-count behavior.
    /// The count includes regular period-data transactions followed by the
    /// persisted system-transaction hash list, without exposing a `FinalChain`
    /// object or transaction vector to public adapters.
    pub fn transaction_count_by_block_number(&self, block_number: u64) -> Result<u64> {
        if self
            .storage
            .final_chain()
            .block_hash_by_number(block_number)?
            .is_none()
        {
            return Ok(0);
        }
        let regular = self.storage.transaction().count(block_number)?;
        let system = self.system_transaction_hashes(block_number)?.len() as u64;
        regular
            .checked_add(system)
            .context("CONSENSUS_QUERY_TRANSACTION_COUNT_OVERFLOW")
    }

    fn system_transaction_hashes(&self, block_number: u64) -> Result<Vec<H256>> {
        let hashes_rlp = self
            .storage
            .transaction()
            .period_system_hashes_rlp(block_number)
            .context("CONSENSUS_QUERY_SYSTEM_TRANSACTION_HASHES")?;
        if hashes_rlp.is_empty() {
            return Ok(Vec::new());
        }
        let hashes = Rlp::new(&hashes_rlp);
        (0..hashes.item_count()?)
            .map(|index| {
                h256_bytes(
                    hashes
                        .at(index)
                        .context("CONSENSUS_QUERY_SYSTEM_TRANSACTION_HASH_INDEX")?
                        .data()
                        .context("CONSENSUS_QUERY_SYSTEM_TRANSACTION_HASH")?,
                )
            })
            .collect()
    }

    /// Returns the finalized transaction count for a block hash.
    ///
    /// Missing block-hash rows return zero. The block-number translation stays
    /// inside the query facade so ETH RPC callers do not read `FinalChain`
    /// indexes directly in Rust mode.
    pub fn transaction_count_by_block_hash(&self, block_hash: [u8; 32]) -> Result<u64> {
        let Some(block_number_bytes) = self
            .storage
            .final_chain()
            .block_number_by_hash(H256::from(block_hash))?
        else {
            return Ok(0);
        };
        let block_number = decode_u64_le(
            &block_number_bytes,
            "CONSENSUS_QUERY_TRANSACTION_COUNT_BLOCK_NUMBER",
        )?;
        self.transaction_count_by_block_number(block_number)
    }

    fn transaction_receipt_for_transaction(
        &self,
        transaction: TransactionView,
    ) -> Result<TransactionReceiptView> {
        if !transaction.found || !transaction.location_found {
            return Ok(TransactionReceiptView::default());
        }

        let transaction_hash = H256::from(transaction.hash);
        let receipt_rlp = match self
            .receipt_by_period_position(transaction.block_number, transaction.transaction_index)
            .context("CONSENSUS_QUERY_TRANSACTION_RECEIPT_BY_PERIOD")?
        {
            Some(receipt_rlp) => Some(receipt_rlp),
            None => self
                .storage
                .final_chain()
                .receipt_by_trx_hash(transaction_hash)
                .context("CONSENSUS_QUERY_TRANSACTION_RECEIPT_BY_HASH")?,
        };
        let Some(receipt_rlp) = receipt_rlp else {
            return Ok(TransactionReceiptView::default());
        };

        Ok(TransactionReceiptView {
            found: true,
            transaction_hash: transaction.hash,
            transaction_source: transaction.source,
            transaction_rlp: transaction.transaction_rlp,
            receipt_rlp,
            block_number: transaction.block_number,
            transaction_index: transaction.transaction_index,
            is_system: transaction.is_system,
            block_hash_found: transaction.block_hash_found,
            block_hash: transaction.block_hash,
        })
    }

    /// Returns a public transaction receipt view by transaction hash.
    ///
    /// Missing transaction location, transaction payload, or receipt bytes
    /// return `found == false`. The receipt bytes are loaded through the
    /// finalized period receipt list when available and fall back to the legacy
    /// receipt-by-transaction-hash row, matching the C++ FinalChain lookup
    /// contract. Malformed transaction-location or block-hash rows are returned
    /// as errors with stable context labels.
    pub fn transaction_receipt_by_hash(&self, hash: [u8; 32]) -> Result<TransactionReceiptView> {
        let transaction = self.transaction_by_hash(hash)?;
        self.transaction_receipt_for_transaction(transaction)
    }

    /// Returns all public regular and system transaction receipt views for a finalized block number.
    ///
    /// Unknown blocks return an empty vector, matching `eth_getBlockReceipts`
    /// empty-array behavior. For known finalized blocks, the query resolves the
    /// Rust-owned transaction count, indexed transaction payloads, and receipt
    /// rows inside the facade so public RPC code does not call `FinalChain`
    /// directly for block receipt expansion. Missing transaction or receipt rows
    /// in a known block are reported as storage-consistency errors.
    pub fn transaction_receipts_by_block_number(
        &self,
        block_number: u64,
    ) -> Result<Vec<TransactionReceiptView>> {
        let count = self.transaction_count_by_block_number(block_number)?;
        let mut receipts = Vec::with_capacity(count as usize);
        for transaction_index in 0..count {
            let transaction =
                self.transaction_by_block_number_and_index(block_number, transaction_index)?;
            if !transaction.found {
                anyhow::bail!("CONSENSUS_QUERY_BLOCK_RECEIPT_TRANSACTION_MISSING");
            }
            let receipt = self.transaction_receipt_for_transaction(transaction)?;
            if !receipt.found {
                anyhow::bail!("CONSENSUS_QUERY_BLOCK_RECEIPT_MISSING");
            }
            receipts.push(receipt);
        }
        Ok(receipts)
    }
}
