//! Records journal reads and checks their consistency within a native invocation.

use std::{cell::RefCell, collections::BTreeMap};

use rustaxa_consensus::native_projection_context::FinalChainNativeRawRead;
use rustaxa_consensus::native_session::{
    FinalChainNativeAccount, FinalChainNativeStateRead, FinalChainNativeStateReadError,
};
use rustaxa_evm::contracts::{NativeJournalRead, NativeJournalReadError};
use rustaxa_types::concrete_state::{ConcreteRead, ConcreteStorageKey};

type RawIdentity = ([u8; 20], ConcreteStorageKey);

#[derive(Clone, Debug, Default)]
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
        let previous = self.reads.borrow().clone();
        for address in previous.accounts.keys() {
            self.account(*address)?;
        }
        for (address, key) in previous.raw.keys() {
            self.raw_storage(*address, key)?;
        }
        Ok(())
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
        let account = self.journal.account(address).map_err(state_read_error)?;
        let account = FinalChainNativeAccount {
            exists: account.exists,
            nonce: account.nonce,
            balance: account.balance.value().clone(),
        };
        let mut reads = self.reads.borrow_mut();
        if let Some(previous) = reads.accounts.get(&address) {
            if previous != &account {
                return Err(FinalChainNativeStateReadError::Invariant(format!(
                    "native account read changed during one phase: {address:?}"
                )));
            }
        } else {
            reads.accounts.insert(address, account.clone());
        }
        Ok(account)
    }

    fn raw_storage(
        &self,
        address: [u8; 20],
        key: &ConcreteStorageKey,
    ) -> Result<ConcreteRead<Vec<u8>>, FinalChainNativeStateReadError> {
        let value = self
            .journal
            .raw_storage(address, key)
            .map_err(state_read_error)?;
        let identity = (address, *key);
        let mut reads = self.reads.borrow_mut();
        if let Some(previous) = reads.raw.get(&identity) {
            if previous != &value {
                return Err(FinalChainNativeStateReadError::Invariant(format!(
                    "native raw read changed during one phase: {address:?}/{key:?}"
                )));
            }
        } else {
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
