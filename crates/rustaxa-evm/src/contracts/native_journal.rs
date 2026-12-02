//! Journal read and mutation contracts for native execution.

use rustaxa_types::{
    FinalChainNonce,
    concrete_state::{ConcreteRead, ConcreteReadError, ConcreteStorageKey},
};

use super::ExecutionBalance;

/// Current authoritative account facts exposed by the execution journal.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NativeJournalAccount {
    /// Whether the account exists after all earlier journal operations.
    pub exists: bool,
    /// Current arbitrary-width account nonce.
    pub nonce: FinalChainNonce,
    /// Current signed execution balance.
    pub balance: ExecutionBalance,
}

/// Failure while reading the authoritative current journal for native execution.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum NativeJournalReadError {
    /// The immutable concrete-state fallback could not be read safely.
    State(ConcreteReadError),
    /// Journal overlays and account lifecycle facts are inconsistent.
    Invariant(String),
}

impl std::fmt::Display for NativeJournalReadError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "native journal read: {self:?}")
    }
}

impl std::error::Error for NativeJournalReadError {}

/// Narrow current-state view required by existing native kernels.
///
/// Reads include earlier ordinary mutations and frame rollbacks. Raw reads use
/// the native lane rather than the ordinary storage overlay.
pub trait NativeJournalRead {
    /// Reads retained native input independently from account visibility.
    fn borrowed_raw_storage(
        &self,
        _address: [u8; 20],
        _key: &ConcreteStorageKey,
    ) -> Option<Vec<u8>> {
        None
    }

    /// Loads current existence, nonce and balance for one account.
    fn account(&self, address: [u8; 20]) -> Result<NativeJournalAccount, NativeJournalReadError>;

    /// Loads the current exact bytes in the native raw lane.
    fn raw_storage(
        &self,
        address: [u8; 20],
        key: &ConcreteStorageKey,
    ) -> Result<ConcreteRead<Vec<u8>>, NativeJournalReadError>;
}

/// One ordered ordinary-account mutation produced by a native kernel.
///
/// The journal validates and applies these variants sequentially. They use the
/// ordinary checkpoint lane and therefore revert with the containing frame.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum NativeOrdinaryAccountMutation {
    /// Ensure existence without dirtying an existing account, matching a zero debit.
    /// Creating an absent account remains an ordinary rollback effect.
    EnsureExists {
        address: [u8; 20],
        expected_exists: bool,
    },
    /// Replace a balance after validating current existence and value.
    Balance {
        address: [u8; 20],
        expected_exists: bool,
        expected: ExecutionBalance,
        replacement: ExecutionBalance,
    },
    /// Replace a nonce after validating current existence and value.
    Nonce {
        address: [u8; 20],
        expected_exists: bool,
        expected: FinalChainNonce,
        replacement: FinalChainNonce,
    },
    /// Apply the reference account-touch/existence transition.
    Touch {
        address: [u8; 20],
        expected_exists: bool,
    },
}

/// Exact nonempty bytes for a native raw-storage put.
#[repr(transparent)]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NativeRawValue(Vec<u8>);

impl NativeRawValue {
    /// Constructs a put value; empty bytes are deletion in the reference.
    pub fn new(value: Vec<u8>) -> Result<Self, NativeRawValueError> {
        if value.is_empty() {
            Err(NativeRawValueError)
        } else {
            Ok(Self(value))
        }
    }

    /// Borrows the exact physical bytes.
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// Returns the exact physical bytes.
    pub fn into_bytes(self) -> Vec<u8> {
        self.0
    }
}

/// Empty bytes cannot be represented as a native raw-storage put.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NativeRawValueError;

impl std::fmt::Display for NativeRawValueError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("empty native raw value denotes deletion")
    }
}

impl std::error::Error for NativeRawValueError {}

/// Exact native raw-storage operation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum NativeRawOperation {
    /// Store these exact bytes, including a nonempty all-zero count.
    Put(NativeRawValue),
    /// Delete the row; this is distinct from storing zero bytes.
    Delete,
}

/// One ordered raw mutation emitted by a native business transition.
///
/// `expected` binds the serializer to the raw overlay visible before this
/// operation. It preserves absent/tombstone/value distinctions and prevents an
/// adapter from regenerating untouched rows from a normalized projection.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NativeRawMutation {
    /// Native contract whose storage trie owns the row.
    pub address: [u8; 20],
    /// Logical unhashed storage key.
    pub key: ConcreteStorageKey,
    /// Raw value expected before this operation.
    pub expected: ConcreteRead<Vec<u8>>,
    /// Exact put/delete operation to apply in vector order.
    pub operation: NativeRawOperation,
}
