//! Ordinary and transient storage paths, with full-width integer reads.

use super::duration::duration_journal_storage_event;
use super::{ExecutionJournal, JournalAddress, JournalError, StorageCell, Undo};
use num_bigint::BigUint;
use rustaxa_types::concrete_state::execution::ConcreteExecutionRead;
use rustaxa_types::concrete_state::{ConcreteRead, ConcreteStorageKey};
use std::collections::btree_map::Entry;

impl<R: ConcreteExecutionRead> ExecutionJournal<R> {
    /// Reads original and current ordinary storage without consulting raw dirty bytes.
    pub fn ordinary_storage(
        &self,
        address: JournalAddress,
        key: ConcreteStorageKey,
    ) -> Result<(BigUint, BigUint), JournalError> {
        let account = self.current_account_state(address)?;
        let result = if !account.exists {
            (BigUint::default(), BigUint::default())
        } else if let Some(cell) = self.ordinary.get(&(address, key)) {
            (cell.original.clone(), cell.current.clone())
        } else {
            let value = committed_ordinary_value(
                &self.reader,
                address,
                key,
                account.storage_root,
                self.staged_storage,
            )?;
            (value.clone(), value)
        };
        duration_journal_storage_event("read_storage_original", address, key, &result.0);
        duration_journal_storage_event("read_storage_current", address, key, &result.1);
        Ok(result)
    }

    /// Replaces current ordinary storage while retaining its first-read original value.
    ///
    /// Undo retains the restored value as a dirty-map entry, matching Go. It is
    /// written only if a surviving mutation makes the account flush; reverting
    /// account creation removes the whole ordinary map for that account.
    pub fn set_ordinary_storage(
        &mut self,
        address: JournalAddress,
        key: ConcreteStorageKey,
        value: BigUint,
    ) -> Result<(), JournalError> {
        self.ensure_account(address)?;
        let account = self
            .accounts
            .get_mut(&address)
            .expect("account was ensured");
        let previous = match self.ordinary.entry((address, key)) {
            Entry::Occupied(mut entry) => {
                let current = &mut entry.get_mut().current;
                if *current == value {
                    return Ok(());
                }
                duration_journal_storage_event("storage", address, key, &value);
                std::mem::replace(current, value)
            }
            Entry::Vacant(entry) => {
                let original = committed_ordinary_value(
                    &self.reader,
                    address,
                    key,
                    account.storage_root,
                    self.staged_storage,
                )?;
                if original == value {
                    return Ok(());
                }
                duration_journal_storage_event("storage", address, key, &value);
                entry.insert(StorageCell {
                    original: original.clone(),
                    current: value,
                });
                original
            }
        };
        account.mod_count = account.mod_count.saturating_add(1);
        self.undo.push(Undo::Storage {
            address,
            key,
            previous,
        });
        Ok(())
    }

    /// Reads transaction-local transient storage; missing values are zero.
    pub fn transient_storage(&self, address: JournalAddress, key: ConcreteStorageKey) -> [u8; 32] {
        self.transient
            .get(&(address, key))
            .copied()
            .unwrap_or([0_u8; 32])
    }

    /// Writes transient storage under the construction-bound rollback rules.
    ///
    /// Corrected writes retain previous presence and value for frame undo.
    /// Historical writes survive frame revert. Both clear at transaction settlement.
    pub fn set_transient_storage(
        &mut self,
        address: JournalAddress,
        key: ConcreteStorageKey,
        value: [u8; 32],
    ) {
        if self.correction_stage.transient_rollback() {
            self.undo.push(Undo::Transient {
                address,
                key,
                previous: self.transient.get(&(address, key)).copied(),
            });
        }
        if value == [0_u8; 32] {
            self.transient.remove(&(address, key));
        } else {
            self.transient.insert((address, key), value);
        }
    }
}

fn committed_ordinary_value<R: ConcreteExecutionRead>(
    reader: &R,
    address: JournalAddress,
    key: ConcreteStorageKey,
    storage_root: Option<[u8; 32]>,
    staged_storage: Option<fn(&R, JournalAddress) -> bool>,
) -> Result<BigUint, JournalError> {
    if storage_root.is_none()
        && !reader.has_staged_ordinary_storage(address)
        && !staged_storage.is_some_and(|check| check(reader, address))
    {
        return Ok(BigUint::default());
    }
    Ok(read_storage_integer(reader.ordinary_storage(address, key)?))
}

fn read_storage_integer(read: ConcreteRead<Vec<u8>>) -> BigUint {
    match read {
        ConcreteRead::Present(bytes) => BigUint::from_bytes_be(&bytes),
        ConcreteRead::Absent | ConcreteRead::Tombstone => BigUint::default(),
    }
}
