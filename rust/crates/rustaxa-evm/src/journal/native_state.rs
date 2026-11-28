//! The native state port and the application of ordered native-account effects.

#[cfg(feature = "synthetic-fixtures")]
use super::cleanup_diagnostic_observer;
use super::duration::duration_journal_event;
use super::native_duration::duration_native_account_event;
use super::{ExecutionJournal, JournalAddress, JournalError, NativeAccountField};
use crate::contracts::{
    NativeJournalAccount, NativeJournalRead, NativeJournalReadError, NativeOrdinaryAccountMutation,
    NativeRawOperation,
};
use rustaxa_types::concrete_state::execution::ConcreteExecutionRead;
use rustaxa_types::concrete_state::{ConcreteRead, ConcreteStorageKey};

impl<R: ConcreteExecutionRead> ExecutionJournal<R> {
    /// Validates and applies ordered native ordinary-account effects.
    ///
    /// Each effect observes all prior effects in the slice. A mismatch aborts
    /// the pending period; callers must not reuse the partially advanced
    /// journal. `EnsureExists` preserves zero-debit semantics without touching
    /// an existing empty account. `Touch` applies the separate zero-credit rule;
    /// either can establish existence before a later nonce/balance effect.
    pub fn apply_native_account_mutations(
        &mut self,
        mutations: &[NativeOrdinaryAccountMutation],
    ) -> Result<(), JournalError> {
        for mutation in mutations {
            match mutation {
                NativeOrdinaryAccountMutation::EnsureExists {
                    address,
                    expected_exists,
                } => {
                    let account = self.account(*address)?;
                    self.expect_native(
                        *address,
                        account.exists == *expected_exists,
                        NativeAccountField::Existence,
                    )?;
                    self.ensure_account(*address)?;
                }
                NativeOrdinaryAccountMutation::Touch {
                    address,
                    expected_exists,
                } => {
                    let account = self.account(*address)?;
                    self.expect_native(
                        *address,
                        account.exists == *expected_exists,
                        NativeAccountField::Existence,
                    )?;
                    self.touch_account(*address)?;
                }
                NativeOrdinaryAccountMutation::Balance {
                    address,
                    expected_exists,
                    expected,
                    replacement,
                } => {
                    let account = self.account(*address)?;
                    self.expect_native(
                        *address,
                        account.exists == *expected_exists,
                        NativeAccountField::Existence,
                    )?;
                    self.expect_native(
                        *address,
                        account.balance == *expected,
                        NativeAccountField::Balance,
                    )?;
                    self.set_balance(*address, replacement.clone())?;
                }
                NativeOrdinaryAccountMutation::Nonce {
                    address,
                    expected_exists,
                    expected,
                    replacement,
                } => {
                    let account = self.account(*address)?;
                    self.expect_native(
                        *address,
                        account.exists == *expected_exists,
                        NativeAccountField::Existence,
                    )?;
                    self.expect_native(
                        *address,
                        account.nonce == *expected,
                        NativeAccountField::Nonce,
                    )?;
                    self.set_nonce(*address, replacement.clone())?;
                }
            }
            duration_native_account_event("applied_account", mutation);
        }
        Ok(())
    }

    pub(crate) fn native_memory_frame(&self) -> crate::borrowed_memory::FrameMemory {
        self.borrowed_memory.frame()
    }

    pub(crate) fn synchronize_native_memory(
        &mut self,
        frame: &mut crate::borrowed_memory::FrameMemory,
        memory: &[u8],
    ) {
        self.borrowed_memory.synchronize(frame, memory);
        self.synchronize_borrowed_raw_values();
    }

    pub(crate) fn release_native_memory(&mut self, frame: crate::borrowed_memory::FrameMemory) {
        self.borrowed_memory.release(frame);
        self.synchronize_borrowed_raw_values();
    }

    pub(super) fn synchronize_borrowed_raw_values(&mut self) {
        for (key, value) in self.borrowed_memory.values() {
            if let Some(NativeRawOperation::Put(current)) = self.raw.get_mut(key) {
                *current = crate::contracts::NativeRawValue::new(value.to_vec())
                    .expect("registered VRF input is nonempty");
            }
        }
    }

    pub(crate) fn bind_native_input(
        &mut self,
        alias: &crate::contracts::NativeInputAlias,
        frame: &crate::borrowed_memory::FrameMemory,
        range: std::ops::Range<usize>,
        memory: &[u8],
    ) -> bool {
        let key = (alias.address, alias.key);
        let Some(NativeRawOperation::Put(value)) = self.raw.get(&key) else {
            return false;
        };
        if memory.get(range.clone()) != Some(value.as_bytes()) {
            return false;
        }
        self.borrowed_memory.bind(key, frame, range, memory)
    }

    /// Reads exact native raw bytes, independently from ordinary dirty storage.
    pub fn raw_storage(
        &self,
        address: JournalAddress,
        key: ConcreteStorageKey,
    ) -> Result<ConcreteRead<Vec<u8>>, JournalError> {
        let result = self.duration_raw_storage_inner(address, key);
        if let Ok(read) = &result {
            match read {
                ConcreteRead::Absent => {
                    duration_journal_event("read_raw_absent", address, &key.0, &[])
                }
                ConcreteRead::Tombstone => {
                    duration_journal_event("read_raw_tombstone", address, &key.0, &[])
                }
                ConcreteRead::Present(value) => {
                    duration_journal_event("read_raw_present", address, &key.0, value)
                }
            }
        }
        result
    }

    fn duration_raw_storage_inner(
        &self,
        address: JournalAddress,
        key: ConcreteStorageKey,
    ) -> Result<ConcreteRead<Vec<u8>>, JournalError> {
        let account = self.current_account(address);
        #[cfg(feature = "synthetic-fixtures")]
        if cleanup_diagnostic_observer::target(address, key)
            && let Err(error) = &account
        {
            cleanup_diagnostic_observer::error("account_error", error);
        }
        if !account?.exists {
            #[cfg(feature = "synthetic-fixtures")]
            if cleanup_diagnostic_observer::target(address, key) {
                if cleanup_diagnostic_observer::active() {
                    cleanup_diagnostic_observer::absent_account_raw(
                        self.accounts.contains_key(&address),
                        self.raw.get(&(address, key)),
                    );
                }
                cleanup_diagnostic_observer::value("account_absent", &ConcreteRead::Absent);
            }
            return Ok(ConcreteRead::Absent);
        }
        if let Some(operation) = self.raw.get(&(address, key)) {
            let value = match operation {
                NativeRawOperation::Put(value) => ConcreteRead::Present(value.as_bytes().to_vec()),
                NativeRawOperation::Delete => ConcreteRead::Present(Vec::new()),
            };
            #[cfg(feature = "synthetic-fixtures")]
            if cleanup_diagnostic_observer::target(address, key) {
                let branch = match operation {
                    NativeRawOperation::Put(_) => "staged_put",
                    NativeRawOperation::Delete => "staged_delete",
                };
                cleanup_diagnostic_observer::value(branch, &value);
            }
            return Ok(value);
        }
        let result = self.reader.storage(address, key);
        #[cfg(feature = "synthetic-fixtures")]
        if cleanup_diagnostic_observer::target(address, key) {
            match &result {
                Ok(value) => cleanup_diagnostic_observer::value("backing", value),
                Err(error) => cleanup_diagnostic_observer::error("backing_error", error),
            }
        }
        result.map_err(JournalError::from)
    }

    /// Applies an irreversible native raw operation for an existing account.
    pub fn set_raw_storage(
        &mut self,
        address: JournalAddress,
        key: ConcreteStorageKey,
        operation: NativeRawOperation,
    ) -> Result<(), JournalError> {
        self.ensure_account(address)?;
        #[cfg(feature = "synthetic-fixtures")]
        if cleanup_diagnostic_observer::target(address, key) {
            cleanup_diagnostic_observer::origin(
                "origin_set",
                &(
                    self.checkpoints.last().map(|c| c.id),
                    self.checkpoints.len(),
                    &operation,
                ),
            );
        }
        match &operation {
            NativeRawOperation::Put(value) => {
                duration_journal_event("raw_write", address, &key.0, value.as_bytes())
            }
            NativeRawOperation::Delete => duration_journal_event("raw_write", address, &key.0, &[]),
        }
        self.borrowed_memory.remove(&(address, key));
        self.raw.insert((address, key), operation);
        let account = self
            .accounts
            .get_mut(&address)
            .expect("account was ensured");
        account.mod_count = account.mod_count.saturating_add(1);
        Ok(())
    }

    fn expect_native(
        &self,
        address: JournalAddress,
        matches: bool,
        field: NativeAccountField,
    ) -> Result<(), JournalError> {
        if matches {
            Ok(())
        } else {
            Err(JournalError::NativeExpectation { address, field })
        }
    }
}

impl<R: ConcreteExecutionRead> NativeJournalRead for ExecutionJournal<R> {
    fn borrowed_raw_storage(&self, address: [u8; 20], key: &ConcreteStorageKey) -> Option<Vec<u8>> {
        self.borrowed_memory
            .value(&(address, *key))
            .map(<[u8]>::to_vec)
    }

    fn account(
        &self,
        address: JournalAddress,
    ) -> Result<NativeJournalAccount, NativeJournalReadError> {
        self.current_account(address)
            .map_err(NativeJournalReadError::State)
    }

    fn raw_storage(
        &self,
        address: JournalAddress,
        key: &ConcreteStorageKey,
    ) -> Result<ConcreteRead<Vec<u8>>, NativeJournalReadError> {
        ExecutionJournal::raw_storage(self, address, *key).map_err(|error| match error {
            JournalError::State(error) => NativeJournalReadError::State(error),
            other => NativeJournalReadError::Invariant(other.to_string()),
        })
    }
}
