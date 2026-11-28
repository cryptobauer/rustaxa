//! Constructor-time enrichment of FinalChain's configured genesis accounts.
//!
//! FinalChain owns semantic genesis balances while StateAPI owns authenticated
//! account metadata and code. This module joins those facts at construction
//! time without publishing storage or treating a concrete reader as chain
//! authority. Application bootstrap must establish the database/chain pairing
//! before calling this opt-in method.

use super::*;
use rustaxa_types::concrete_state::{ConcreteAccountRecord, ConcreteRead, ConcreteStateRead};

impl FinalChain {
    /// Enriches configured period-zero accounts from an authenticated concrete reader.
    ///
    /// The reader must be pinned to period zero and the exact concrete genesis
    /// root configured on this FinalChain. Every address already present in the
    /// semantic genesis snapshot must have an authenticated account row. Its
    /// nonce and full balance must equal the configuration-derived semantics;
    /// storage root, code hash, and code size are then copied into the genesis
    /// snapshot after the referenced code bytes are read and validated.
    /// The numeric balance remains unchanged while its snapshot-byte provenance
    /// becomes the canonical minimal concrete representation. Configuration must
    /// therefore include zero-balance hardfork code accounts that need metadata
    /// hydration; this method does not discover the account trie or invent
    /// semantic balances.
    ///
    /// All reads and validation complete before in-memory state changes. At a
    /// genesis head, the hydrated snapshot also becomes the live account map.
    /// During restart at a later head, only historical snapshot zero changes;
    /// the loaded latest snapshot remains untouched. A pending external-EVM
    /// publication, missing account/code, root mismatch, semantic mismatch,
    /// oversized balance, or corrupt code fails without mutation. The method
    /// performs no database writes and does not authorize adopting an imported
    /// concrete database; application bootstrap owns pairing and recovery.
    pub fn hydrate_concrete_genesis_accounts(
        &mut self,
        reader: &dyn ConcreteStateRead,
    ) -> Result<(), anyhow::Error> {
        anyhow::ensure!(
            self.enforce_genesis_state_root,
            "FINAL_CHAIN_CONCRETE_GENESIS_ROOT_POLICY_DISABLED"
        );
        let identity = reader.identity();
        anyhow::ensure!(
            identity.period == FinalChainBlockNumber::GENESIS,
            "FINAL_CHAIN_CONCRETE_GENESIS_PERIOD_MISMATCH"
        );
        anyhow::ensure!(
            H256::from(identity.state_root) == self.genesis_state_root,
            "FINAL_CHAIN_CONCRETE_GENESIS_ROOT_MISMATCH"
        );
        anyhow::ensure!(
            !self.has_external_evm_pending_publication()?,
            "FINAL_CHAIN_CONCRETE_GENESIS_PENDING_PUBLICATION"
        );

        let head = self.last_block_number_typed()?;
        let latest_snapshot = *self
            .latest_account_snapshot_block
            .get_mut()
            .map_err(|_| anyhow::anyhow!("final-chain latest account snapshot lock poisoned"))?;
        anyhow::ensure!(
            latest_snapshot == head,
            "FINAL_CHAIN_CONCRETE_GENESIS_LATEST_SNAPSHOT_HEAD_MISMATCH"
        );
        let configured = self
            .account_snapshots
            .get_mut()
            .map_err(|_| anyhow::anyhow!("final-chain account snapshot lock poisoned"))?
            .get(&FinalChainBlockNumber::GENESIS)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("FINAL_CHAIN_CONCRETE_GENESIS_SNAPSHOT_MISSING"))?;
        if head.is_genesis() {
            anyhow::ensure!(
                *self
                    .accounts
                    .get_mut()
                    .map_err(|_| anyhow::anyhow!("final-chain account lock poisoned"))?
                    == configured,
                "FINAL_CHAIN_CONCRETE_GENESIS_LIVE_SNAPSHOT_MISMATCH"
            );
        }

        let mut addresses = configured.keys().copied().collect::<Vec<_>>();
        addresses.sort_unstable();
        let mut hydrated = HashMap::with_capacity(configured.len());
        for address in addresses {
            let expected = &configured[&address];
            let record = match reader.account(address)? {
                ConcreteRead::Present(record) => record,
                ConcreteRead::Absent => {
                    anyhow::bail!("FINAL_CHAIN_CONCRETE_GENESIS_ACCOUNT_ABSENT:{address:?}")
                }
                ConcreteRead::Tombstone => {
                    anyhow::bail!("FINAL_CHAIN_CONCRETE_GENESIS_ACCOUNT_TOMBSTONE:{address:?}")
                }
            };
            hydrated.insert(
                address,
                hydrate_account(reader, address, expected, &record)?,
            );
        }

        let accounts = self
            .accounts
            .get_mut()
            .map_err(|_| anyhow::anyhow!("final-chain account lock poisoned"))?;
        let snapshots = self
            .account_snapshots
            .get_mut()
            .map_err(|_| anyhow::anyhow!("final-chain account snapshot lock poisoned"))?;
        if head.is_genesis() {
            *accounts = hydrated.clone();
        }
        snapshots.insert(FinalChainBlockNumber::GENESIS, hydrated);
        Ok(())
    }
}

fn hydrate_account(
    reader: &dyn ConcreteStateRead,
    address: [u8; 20],
    expected: &Account,
    record: &ConcreteAccountRecord,
) -> Result<Account, anyhow::Error> {
    anyhow::ensure!(
        record.account.nonce == expected.nonce,
        "FINAL_CHAIN_CONCRETE_GENESIS_NONCE_MISMATCH:{address:?}"
    );
    let mut balance_bytes = record.account.balance.value().to_bytes_be();
    if balance_bytes == [0] {
        balance_bytes.clear();
    }
    anyhow::ensure!(
        balance_bytes.len() <= 32,
        "FINAL_CHAIN_CONCRETE_GENESIS_BALANCE_EXCEEDS_U256:{address:?}"
    );
    let balance = U256::from_big_endian(&balance_bytes);
    anyhow::ensure!(
        balance == *expected.balance.as_u256(),
        "FINAL_CHAIN_CONCRETE_GENESIS_BALANCE_MISMATCH:{address:?}"
    );

    if record.account.code_size > 0 && record.account.code_hash.is_none() {
        anyhow::bail!("FINAL_CHAIN_CONCRETE_GENESIS_CODE_HASH_MISSING:{address:?}");
    }
    if let Some(code_hash) = record.account.code_hash {
        let code = match reader.code(code_hash)? {
            ConcreteRead::Present(code) => code,
            ConcreteRead::Absent => {
                anyhow::bail!("FINAL_CHAIN_CONCRETE_GENESIS_CODE_ABSENT:{address:?}")
            }
            ConcreteRead::Tombstone => {
                anyhow::bail!("FINAL_CHAIN_CONCRETE_GENESIS_CODE_TOMBSTONE:{address:?}")
            }
        };
        let expected_size = usize::try_from(record.account.code_size)
            .map_err(|_| anyhow::anyhow!("FINAL_CHAIN_CONCRETE_GENESIS_CODE_SIZE_OVERFLOW"))?;
        anyhow::ensure!(
            code.len() == expected_size,
            "FINAL_CHAIN_CONCRETE_GENESIS_CODE_SIZE_MISMATCH:{address:?}"
        );
        anyhow::ensure!(
            concrete_storage_key(&[code.as_slice()]) == code_hash,
            "FINAL_CHAIN_CONCRETE_GENESIS_CODE_HASH_MISMATCH:{address:?}"
        );
    }

    Ok(Account {
        nonce: record.account.nonce.clone(),
        balance: rustaxa_types::FinalChainAccountBalance::from_snapshot_bytes(&balance_bytes)?,
        storage_root_hash: record.account.storage_root.unwrap_or_default(),
        code_hash: record.account.code_hash.unwrap_or_default(),
        code_size: record.account.code_size,
    })
}

#[cfg(test)]
mod tests;
