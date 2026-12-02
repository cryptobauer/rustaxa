//! Records journal reads and checks their consistency within a native invocation.

use std::{cell::RefCell, collections::BTreeMap};

use rustaxa_consensus::native_projection_context::FinalChainNativeRawRead;
use rustaxa_consensus::native_session::{
    FinalChainNativeAccount, FinalChainNativeStateRead, FinalChainNativeStateReadError,
};
use rustaxa_evm::contracts::{NativeJournalRead, NativeJournalReadError};
use rustaxa_types::concrete_state::{ConcreteRead, ConcreteStorageKey};

type RawIdentity = ([u8; 20], ConcreteStorageKey);

#[derive(Debug, Default)]
pub(super) struct RecordedReads {
    pub(super) accounts: BTreeMap<[u8; 20], FinalChainNativeAccount>,
    pub(super) raw: BTreeMap<RawIdentity, ConcreteRead<Vec<u8>>>,
}

impl RecordedReads {
    pub(super) fn raw_reads(
        raw: BTreeMap<RawIdentity, ConcreteRead<Vec<u8>>>,
    ) -> Vec<FinalChainNativeRawRead> {
        raw.into_iter()
            .map(|((address, key), value)| FinalChainNativeRawRead {
                address,
                key,
                value,
            })
            .collect()
    }
}

pub(super) struct RecordingRead<'a> {
    journal: &'a dyn NativeJournalRead,
    reads: RefCell<RecordedReads>,
}

impl<'a> RecordingRead<'a> {
    pub(super) fn new(journal: &'a dyn NativeJournalRead, reads: RecordedReads) -> Self {
        Self {
            journal,
            reads: RefCell::new(reads),
        }
    }

    pub(super) fn into_reads(self) -> RecordedReads {
        self.reads.into_inner()
    }

    pub(super) fn validate_previous(&self) -> Result<(), FinalChainNativeStateReadError> {
        let previous = self.reads.borrow();
        for (&address, expected) in &previous.accounts {
            self.checked_account(address, Some(expected))?;
        }
        for (&(address, key), expected) in &previous.raw {
            self.checked_raw_storage(address, &key, Some(expected))?;
        }
        Ok(())
    }

    fn checked_account(
        &self,
        address: [u8; 20],
        expected: Option<&FinalChainNativeAccount>,
    ) -> Result<FinalChainNativeAccount, FinalChainNativeStateReadError> {
        let account = self.journal.account(address).map_err(state_read_error)?;
        let account = FinalChainNativeAccount {
            exists: account.exists,
            nonce: account.nonce,
            balance: account.balance.value().clone(),
        };
        if expected.is_some_and(|previous| previous != &account) {
            return Err(FinalChainNativeStateReadError::Invariant(format!(
                "native account read changed during one phase: {address:?}"
            )));
        }
        Ok(account)
    }

    fn checked_raw_storage(
        &self,
        address: [u8; 20],
        key: &ConcreteStorageKey,
        expected: Option<&ConcreteRead<Vec<u8>>>,
    ) -> Result<ConcreteRead<Vec<u8>>, FinalChainNativeStateReadError> {
        let value = self
            .journal
            .raw_storage(address, key)
            .map_err(state_read_error)?;
        if expected.is_some_and(|previous| previous != &value) {
            return Err(FinalChainNativeStateReadError::Invariant(format!(
                "native raw read changed during one phase: {address:?}/{key:?}"
            )));
        }
        Ok(value)
    }
}

impl FinalChainNativeStateRead for RecordingRead<'_> {
    fn borrowed_raw_storage(&self, address: [u8; 20], key: &ConcreteStorageKey) -> Option<Vec<u8>> {
        self.journal.borrowed_raw_storage(address, key)
    }
    fn account(
        &self,
        address: [u8; 20],
    ) -> Result<FinalChainNativeAccount, FinalChainNativeStateReadError> {
        let mut reads = self.reads.borrow_mut();
        let previous = reads.accounts.get(&address);
        let account = self.checked_account(address, previous)?;
        if previous.is_none() {
            reads.accounts.insert(address, account.clone());
        }
        Ok(account)
    }

    fn raw_storage(
        &self,
        address: [u8; 20],
        key: &ConcreteStorageKey,
    ) -> Result<ConcreteRead<Vec<u8>>, FinalChainNativeStateReadError> {
        let mut reads = self.reads.borrow_mut();
        let identity = (address, *key);
        let previous = reads.raw.get(&identity);
        let value = self.checked_raw_storage(address, key, previous)?;
        if previous.is_none() {
            reads.raw.insert(identity, value.clone());
        }
        Ok(value)
    }
}

fn state_read_error(error: NativeJournalReadError) -> FinalChainNativeStateReadError {
    match error {
        NativeJournalReadError::State(error) => FinalChainNativeStateReadError::State(error),
        NativeJournalReadError::Invariant(error) => {
            FinalChainNativeStateReadError::Invariant(error)
        }
    }
}
