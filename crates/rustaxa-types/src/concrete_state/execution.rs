//! Fixed execution-read views and one-way adaptation of committed readers.

use super::{
    ConcreteAccountRecord, ConcreteRead, ConcreteReadError, ConcreteStateIdentity,
    ConcreteStateRead, ConcreteStorageKey,
};

/// Immutable execution input from a committed reader or a prepared state phase.
///
/// Every account, slot and code read is pinned to the same fixed view for this
/// reader's lifetime. Prepared views must borrow their storage owner so mutation
/// cannot advance the phase while a journal uses it. Their identity describes
/// that phase, not a published generation or a historical query capability;
/// private preparation tokens and FinalChain approval remain owner-controlled.
/// Account storage roots are derived by storage, while slot reads select raw
/// physical history independently of account/trie reachability. Missing physical
/// history for raw reads still returns `HistoryUnavailable`; neither a prepared identity nor
/// logical nonmembership establishes retention or permits inferred absence.
/// No read creates, repairs, adopts, commits or publishes a database.
///
/// Existing committed readers adapt one-way through the blanket implementation.
/// Implementing this trait alone does not implement [`ConcreteStateRead`] and
/// cannot expose an execution overlay through the committed-query boundary.
pub trait ConcreteExecutionRead {
    /// Returns the fixed committed/prepared phase identity, never a moving head.
    fn identity(&self) -> ConcreteStateIdentity;

    /// Reads exact physical account RLP and matching decoded fields at this view.
    /// Account absence requires authenticated nonmembership or proved coverage.
    fn account(
        &self,
        address: [u8; 20],
    ) -> Result<ConcreteRead<ConcreteAccountRecord>, ConcreteReadError>;

    /// Selects exact raw slot bytes/tombstones from this phase's produced writes
    /// and its pinned committed history. Values are not narrowed or filtered by
    /// account existence; the execution semantic layer owns those decisions.
    fn storage(
        &self,
        address: [u8; 20],
        key: ConcreteStorageKey,
    ) -> Result<ConcreteRead<Vec<u8>>, ConcreteReadError>;

    /// Reads the raw native value visible to execution. Imported views authenticate
    /// this value, including absence, against the current storage root.
    fn native_storage(
        &self,
        address: [u8; 20],
        key: ConcreteStorageKey,
    ) -> Result<ConcreteRead<Vec<u8>>, ConcreteReadError> {
        self.storage(address, key)
    }

    /// Reads a committed ordinary EVM slot. The default preserves raw history
    /// selection. A fixed execution view may prove ordinary absence from its
    /// own trie, but must keep missing native raw history as an error.
    fn ordinary_storage(
        &self,
        address: [u8; 20],
        key: ConcreteStorageKey,
    ) -> Result<ConcreteRead<Vec<u8>>, ConcreteReadError> {
        self.storage(address, key)
    }

    /// Returns verified trie membership and the retained physical slot value.
    /// An orphaned row can survive destruction of the account's storage trie.
    /// The trie proves nonmembership for that row, and the physical value
    /// remains available to historical execution rules.
    fn overlay_predecessor_storage(
        &self,
        address: [u8; 20],
        key: ConcreteStorageKey,
    ) -> Result<(bool, ConcreteRead<Vec<u8>>), ConcreteReadError> {
        let value = self.ordinary_storage(address, key)?;
        Ok((matches!(value, ConcreteRead::Present(_)), value))
    }

    /// Reports whether native reads require authenticated storage membership.
    fn requires_native_storage_membership(&self) -> bool {
        false
    }

    /// Checks whether the authenticated ordinary trie retains any slots after
    /// removing the supplied keys. The reader must stay at the predecessor.
    fn ordinary_storage_remaining(
        &self,
        _address: [u8; 20],
        _deleted: &[ConcreteStorageKey],
    ) -> Result<bool, ConcreteReadError> {
        Err(ConcreteReadError::Corrupt(
            "ordinary storage deletion requires a predecessor trie".into(),
        ))
    }

    /// Reports staged ordinary slots before the storage root is materialized.
    fn has_staged_ordinary_storage(&self, _address: [u8; 20]) -> bool {
        false
    }

    /// Reads immutable staged or committed code by hash. Bytes must match the
    /// hash; consumers also validate reachable account code size and must reject
    /// unavailable referenced code rather than substituting an empty program.
    fn code(&self, code_hash: [u8; 32]) -> Result<ConcreteRead<Vec<u8>>, ConcreteReadError>;
}

impl<T: ConcreteStateRead + ?Sized> ConcreteExecutionRead for T {
    fn identity(&self) -> ConcreteStateIdentity {
        ConcreteStateRead::identity(self)
    }

    fn account(
        &self,
        address: [u8; 20],
    ) -> Result<ConcreteRead<ConcreteAccountRecord>, ConcreteReadError> {
        ConcreteStateRead::account(self, address)
    }

    fn storage(
        &self,
        address: [u8; 20],
        key: ConcreteStorageKey,
    ) -> Result<ConcreteRead<Vec<u8>>, ConcreteReadError> {
        ConcreteStateRead::storage(self, address, key)
    }

    fn ordinary_storage(
        &self,
        address: [u8; 20],
        key: ConcreteStorageKey,
    ) -> Result<ConcreteRead<Vec<u8>>, ConcreteReadError> {
        self.evm_storage(address, key)
    }

    fn code(&self, code_hash: [u8; 32]) -> Result<ConcreteRead<Vec<u8>>, ConcreteReadError> {
        ConcreteStateRead::code(self, code_hash)
    }
}
