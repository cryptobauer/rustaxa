//! Reads finalized account snapshots and transaction or receipt payloads.

use super::*;
use rustaxa_types::concrete_state::{ConcreteRead, ConcreteStateIdentity, ConcreteStateRead};

impl FinalChain {
    /// Returns the account at the finalized head.
    pub fn account(&self, address: [u8; 20]) -> Result<Option<Account>, anyhow::Error> {
        let head = self.last_block_number_typed()?;
        self.finalized_account(head, address, "latest block")
    }

    /// Reads the account at the requested finalized root.
    pub fn account_at_block(
        &self,
        block_number: FinalChainBlockNumber,
        address: [u8; 20],
    ) -> Result<Option<Account>, anyhow::Error> {
        self.finalized_account(block_number, address, "block")
    }

    fn finalized_account(
        &self,
        period: FinalChainBlockNumber,
        address: [u8; 20],
        label: &str,
    ) -> Result<Option<Account>> {
        if let Some(reader) = self.imported_concrete_reader()? {
            let read = if reader.identity().period == period {
                reader.account(address)?
            } else {
                let identity = self.finalized_account_identity(period)?;
                reader
                    .into_retained_checkpoint(identity)?
                    .account_at(identity, address)?
            };
            return account_from_concrete_read(read);
        }
        let snapshots = self
            .account_snapshots
            .lock()
            .map_err(|_| anyhow::anyhow!("final-chain account snapshot lock poisoned"))?;
        let snapshot = snapshots.get(&period).with_context(|| {
            format!(
                "final-chain account snapshot unavailable for {label} {}",
                period.as_u64()
            )
        })?;
        Ok(snapshot.get(&address).cloned())
    }

    pub(super) fn finalized_account_identity(
        &self,
        period: FinalChainBlockNumber,
    ) -> Result<ConcreteStateIdentity> {
        let raw = self
            .storage
            .final_chain()
            .block_header_raw(period.as_u64())?
            .with_context(|| {
                format!(
                    "Missing finalized account header at period {}",
                    period.as_u64()
                )
            })?;
        let header = StoredFinalChainBlockHeader::try_from(StoredBlockHeaderRlp::new(&raw))?;
        Ok(ConcreteStateIdentity {
            period,
            state_root: header.state_root.0,
        })
    }

    /// Clones the complete account snapshot for transient execution at a block.
    ///
    /// Missing historical snapshots remain hard errors; callers must never
    /// substitute the latest account state for a requested finalized block.
    pub(super) fn account_snapshot_map_at_block(
        &self,
        block_number: FinalChainBlockNumber,
    ) -> Result<HashMap<[u8; 20], Account>, anyhow::Error> {
        self.account_snapshots
            .lock()
            .map_err(|_| anyhow::anyhow!("final-chain account snapshot lock poisoned"))?
            .get(&block_number)
            .cloned()
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "final-chain account snapshot unavailable for block {}",
                    block_number.as_u64()
                )
            })
    }

    /// Returns canonical transaction RLPs for a finalized period.
    pub fn transaction_rlps(
        &self,
        period: FinalChainBlockNumber,
    ) -> Result<Vec<Vec<u8>>, anyhow::Error> {
        Ok(self
            .transaction_rlps_with_system_marker(period)?
            .into_iter()
            .map(|(transaction, _)| transaction)
            .collect())
    }

    /// Returns canonical finalized transaction RLPs with persisted system markers.
    ///
    /// Regular transactions retain period-data order and system transactions
    /// follow in their persisted period hash-list order. Malformed system hashes and missing
    /// system payloads return errors.
    pub fn transaction_rlps_with_system_marker(
        &self,
        period: FinalChainBlockNumber,
    ) -> Result<Vec<(Vec<u8>, bool)>, anyhow::Error> {
        let period_data = self.storage.period().data_raw(period.as_u64())?;
        let mut transaction_rlps = Vec::new();
        if !period_data.is_empty() {
            let period_data_rlp = Rlp::new(&period_data);
            let transactions = period_data_rlp.at(3)?;
            let count = transactions.item_count()?;
            transaction_rlps.reserve(count);
            for i in 0..count {
                transaction_rlps.push((transactions.at(i)?.as_raw().to_vec(), false));
            }
        }
        let system_hashes = self
            .storage
            .transaction()
            .period_system_hashes_rlp(period.as_u64())?;
        if !system_hashes.is_empty() {
            let hashes = Rlp::new(&system_hashes);
            let count = hashes.item_count()?;
            transaction_rlps.reserve(count);
            for index in 0..count {
                let hash = h256_from_slice(
                    hashes.at(index)?.data()?,
                    "finalized system transaction hash",
                )?;
                let transaction =
                    self.storage
                        .transaction()
                        .system_rlp(hash)?
                        .ok_or_else(|| {
                            anyhow::anyhow!("missing finalized system transaction {hash:#x}")
                        })?;
                transaction_rlps.push((transaction, true));
            }
        }
        Ok(transaction_rlps)
    }

    /// Returns one finalized transaction receipt RLP by block period and position.
    pub fn transaction_receipt_rlp(
        &self,
        period: FinalChainBlockNumber,
        position: FinalChainTransactionPosition,
    ) -> Result<Option<Vec<u8>>, anyhow::Error> {
        let receipts_rlp = self.storage.period().receipt(period.as_u64())?;
        if receipts_rlp.is_empty() {
            return Ok(None);
        }
        let receipts = Rlp::new(&receipts_rlp);
        let position = position.as_u32() as usize;
        if position >= receipts.item_count()? {
            return Ok(None);
        }
        Ok(Some(receipts.at(position)?.as_raw().to_vec()))
    }

    #[cfg(test)]
    pub(super) fn current_account_snapshot(
        &self,
    ) -> Result<HashMap<[u8; 20], Account>, anyhow::Error> {
        self.account_snapshots
            .lock()
            .map_err(|_| anyhow::anyhow!("final-chain account snapshot lock poisoned"))?
            .last_key_value()
            .map(|(_, accounts)| accounts.clone())
            .ok_or_else(|| anyhow::anyhow!("final-chain account snapshot unavailable"))
    }

    pub(super) fn insert_account_snapshot(
        &self,
        block_number: FinalChainBlockNumber,
        accounts: HashMap<[u8; 20], Account>,
    ) -> Result<(), anyhow::Error> {
        self.account_snapshots
            .lock()
            .map_err(|_| anyhow::anyhow!("final-chain account snapshot lock poisoned"))?
            .insert(block_number, accounts);
        Ok(())
    }
}

pub(super) fn account_from_concrete_read(
    read: ConcreteRead<rustaxa_types::concrete_state::ConcreteAccountRecord>,
) -> Result<Option<Account>> {
    match read {
        ConcreteRead::Present(record) => Ok(Some(account_from_concrete_record(record)?)),
        ConcreteRead::Absent | ConcreteRead::Tombstone => Ok(None),
    }
}

pub(super) fn account_from_concrete_record(
    record: rustaxa_types::concrete_state::ConcreteAccountRecord,
) -> Result<Account> {
    let balance = record.account.balance.value();
    ensure!(
        balance.bits() <= 256,
        "FINAL_CHAIN_ACCOUNT_BALANCE_EXCEEDS_U256"
    );
    let raw_balance = Rlp::new(&record.physical_rlp).at(1)?.data()?;
    let balance = if raw_balance.len() == 32 {
        rustaxa_types::FinalChainAccountBalance::from_snapshot_bytes(raw_balance)?
    } else {
        rustaxa_types::FinalChainAccountBalance::new_account(U256::from_big_endian(
            &balance.to_bytes_be(),
        ))
    };
    Ok(Account {
        nonce: record.account.nonce,
        balance,
        storage_root_hash: record.account.storage_root.unwrap_or_default(),
        code_hash: record.account.code_hash.unwrap_or_default(),
        code_size: record.account.code_size,
    })
}
