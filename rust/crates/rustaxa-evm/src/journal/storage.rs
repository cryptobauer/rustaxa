//! Ordinary and transient storage paths, with full-width integer reads.

use super::duration::duration_journal_event;
use super::{ExecutionJournal, JournalAddress, JournalError, StorageCell, Undo};
use num_bigint::BigUint;
use rustaxa_types::concrete_state::execution::ConcreteExecutionRead;
use rustaxa_types::concrete_state::{ConcreteRead, ConcreteStorageKey};

impl<R: ConcreteExecutionRead> ExecutionJournal<R> {
    /// Reads original and current ordinary storage without consulting raw dirty bytes.
    pub fn ordinary_storage(
        &self,
        address: JournalAddress,
        key: ConcreteStorageKey,
    ) -> Result<(BigUint, BigUint), JournalError> {
        let result = if !self.current_account(address)?.exists {
            (BigUint::default(), BigUint::default())
        } else if let Some(cell) = self.ordinary.get(&(address, key)) {
            (cell.original.clone(), cell.current.clone())
        } else {
            let value = self.committed_ordinary_value(address, key)?;
            (value.clone(), value)
        };
        let key_bytes = key
            .0
            .iter()
            .position(|byte| *byte != 0)
            .map_or(&key.0[32..], |first| &key.0[first..]);
        let value = if result.1 == BigUint::default() {
            Vec::new()
        } else {
            result.1.to_bytes_be()
        };
        let original = if result.0 == BigUint::default() {
            Vec::new()
        } else {
            result.0.to_bytes_be()
        };
        duration_journal_event("read_storage_original", address, key_bytes, &original);
        duration_journal_event("read_storage_current", address, key_bytes, &value);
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
        let map_key = (address, key);
        let previous = self.ordinary.get(&map_key).cloned();
        let mut cell = match previous.clone() {
            Some(cell) => cell,
            None => {
                let original = self.committed_ordinary_value(address, key)?;
                StorageCell {
                    original: original.clone(),
                    current: original,
                    dirty: false,
                }
            }
        };
        if cell.current == value {
            return Ok(());
        }
        let account = self
            .accounts
            .get_mut(&address)
            .expect("account was ensured");
        account.mod_count = account.mod_count.saturating_add(1);
        let key_bytes = key
            .0
            .iter()
            .position(|byte| *byte != 0)
            .map_or(&key.0[32..], |first| &key.0[first..]);
        let value_bytes = if value == BigUint::default() {
            Vec::new()
        } else {
            value.to_bytes_be()
        };
        duration_journal_event("storage", address, key_bytes, &value_bytes);
        self.undo.push(Undo::Storage {
            address,
            key,
            previous: cell.clone(),
        });
        cell.current = value;
        cell.dirty = true;
        self.ordinary.insert(map_key, cell);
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

    fn committed_ordinary_value(
        &self,
        address: JournalAddress,
        key: ConcreteStorageKey,
    ) -> Result<BigUint, JournalError> {
        let storage_root = match self.accounts.get(&address) {
            Some(account) => account.storage_root,
            None => match self.reader.account(address)? {
                ConcreteRead::Present(record) => record.account.storage_root,
                ConcreteRead::Absent | ConcreteRead::Tombstone => None,
            },
        };
        if storage_root.is_none() {
            return Ok(BigUint::default());
        }
        Ok(read_storage_integer(
            self.reader.ordinary_storage(address, key)?,
        ))
    }
}

fn read_storage_integer(read: ConcreteRead<Vec<u8>>) -> BigUint {
    match read {
        ConcreteRead::Present(bytes) => BigUint::from_bytes_be(&bytes),
        ConcreteRead::Absent | ConcreteRead::Tombstone => BigUint::default(),
    }
}
