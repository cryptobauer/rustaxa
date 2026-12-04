//! Transaction-local concrete execution state and rollback rules.
//!
//! The journal keeps ordinary account/storage changes, native raw bytes and
//! transient state in distinct lanes because the pinned EVM gives them
//! different read, rollback and persistence behavior. It reads immutable state
//! through [`ConcreteExecutionRead`] and emits a typed write plan; it never writes a
//! database or publishes a FinalChain generation.

use crate::contracts::{
    BalanceConversionError, ConsensusNativeObservation, ExecutionBalance, ExecutionLog,
    NativeRawOperation,
};
use crate::profile::CorrectionStage;
use num_bigint::{BigInt, BigUint};
use rustaxa_types::FinalChainNonce;
use rustaxa_types::concrete_state::execution::ConcreteExecutionRead;
use rustaxa_types::concrete_state::{ConcreteReadError, ConcreteStorageKey};
use std::collections::BTreeMap;

mod account;
mod checkpoint;
mod dashboard_diff;
mod duration;
mod lifecycle;
mod native_duration;
mod native_state;
mod settlement;
mod storage;

pub(crate) use dashboard_diff::{DashboardState, DashboardStateError};
pub use duration::{
    DurationJournalEvent, duration_journal_arm, duration_journal_is_armed,
    duration_journal_plan_event, duration_journal_prepared_account,
    duration_journal_prepared_stage, duration_journal_reward_boundary,
    duration_journal_stage_event, duration_journal_take,
};
pub(crate) use duration::{
    DurationTransferDecisionObservation, duration_journal_admission_terminal,
    duration_journal_consumer, duration_journal_no_refund, duration_journal_ordinary_metadata,
    duration_journal_read_role, duration_journal_refund_frame, duration_journal_refund_opcode,
    duration_journal_refund_root, duration_journal_storage_consumer,
    duration_journal_transfer_decision,
};
pub use lifecycle::{
    JournalLifecycleEvent, JournalLifecycleReceipt, JournalReceiptToken,
    validate_lifecycle_receipt_token,
};
pub(crate) use native_duration::{
    duration_journal_native_scope, duration_native_apply_account_event,
    duration_native_apply_raw_event, duration_native_insufficient_gas,
    duration_native_outcome_status,
};
pub use native_duration::{
    duration_native_account_event, duration_native_outcome_boundary, duration_native_raw_event,
};
pub use settlement::{
    JournalAccountMetadata, JournalAccountOperation, JournalAccountWrite, JournalCodeWrite,
    JournalRawWrite, JournalStorageWrite, JournalWritePlan, SettledTransaction,
};

/// Unhashed EVM account address.
pub type JournalAddress = [u8; 20];

/// Opaque token for the current top frame checkpoint.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct JournalCheckpoint(u64);

/// Failure to read, mutate, settle or flush journal state.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum JournalError {
    /// Lifecycle evidence was incomplete or inconsistent.
    InvalidLifecycleReceipt,
    /// Immutable concrete state could not be read safely.
    State(ConcreteReadError),
    /// A checkpoint was committed/reverted out of stack order.
    CheckpointOrder,
    /// Transaction settlement was requested with open frame checkpoints.
    OpenCheckpoints,
    /// A settled account balance cannot cross the unsigned persistence boundary.
    Balance(BalanceConversionError),
    /// Refund arithmetic exceeded its unsigned domain.
    RefundOverflow,
    /// A signed interpreter delta would make the cumulative refund negative.
    RefundUnderflow,
    /// The reference rejects replacing a nonce with a smaller value.
    NonceDecrease,
    /// Native ordinary output was not based on the current journal state.
    NativeExpectation {
        /// Account whose expected state was stale.
        address: JournalAddress,
        /// Field whose expectation did not match.
        field: NativeAccountField,
    },
    /// A live account references code without a physical hash.
    MissingCodeHash {
        /// Account containing the invalid reference.
        address: JournalAddress,
    },
    /// Referenced code bytes are absent or tombstoned.
    ReferencedCodeMissing {
        /// Account containing the reference.
        address: JournalAddress,
        /// Missing code hash.
        code_hash: [u8; 32],
    },
    /// Referenced code length differs from the declared account size.
    CodeSizeMismatch {
        /// Account containing the reference.
        address: JournalAddress,
        /// Declared size.
        declared: u64,
        /// Loaded size.
        actual: usize,
    },
    /// Referenced code bytes do not hash to the account's code hash.
    CodeHashMismatch {
        /// Account containing the reference.
        address: JournalAddress,
        /// Declared code hash.
        declared: [u8; 32],
        /// Hash of loaded bytes.
        actual: [u8; 32],
    },
}

impl std::fmt::Display for JournalError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "execution journal: {self:?}")
    }
}

impl std::error::Error for JournalError {}

impl From<ConcreteReadError> for JournalError {
    fn from(error: ConcreteReadError) -> Self {
        Self::State(error)
    }
}

/// Account field used to classify a stale native-kernel mutation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NativeAccountField {
    /// Account existence/touch state.
    Existence,
    /// Signed execution balance.
    Balance,
    /// Arbitrary-width nonce.
    Nonce,
}

#[derive(Clone, Debug)]
struct JournalAccount {
    exists: bool,
    suicided: bool,
    mod_count: u32,
    times_touched: u32,
    nonce: FinalChainNonce,
    balance: ExecutionBalance,
    storage_root: Option<[u8; 32]>,
    code_hash: Option<[u8; 32]>,
    code_size: u64,
    code: Option<Vec<u8>>,
}

impl JournalAccount {
    fn empty(&self) -> bool {
        self.nonce.is_zero() && self.balance.value() == &BigInt::default() && self.code_size == 0
    }
}

#[derive(Clone, Debug)]
struct StorageCell {
    original: BigUint,
    current: BigUint,
}

#[derive(Clone, Debug)]
enum Undo {
    Transient {
        address: JournalAddress,
        key: ConcreteStorageKey,
        previous: Option<[u8; 32]>,
    },
    Suicide {
        address: JournalAddress,
        previous: bool,
        balance: ExecutionBalance,
    },
    Creation {
        address: JournalAddress,
        previous: Option<JournalAccount>,
        lifecycle_creation: usize,
    },
    Touch {
        address: JournalAddress,
    },
    Nonce {
        address: JournalAddress,
        previous: FinalChainNonce,
    },
    Balance {
        address: JournalAddress,
        previous: ExecutionBalance,
    },
    Code {
        address: JournalAddress,
    },
    Storage {
        address: JournalAddress,
        key: ConcreteStorageKey,
        previous: BigUint,
    },
}

#[derive(Clone, Copy, Debug)]
struct CheckpointState {
    id: JournalCheckpoint,
    undo_len: usize,
    logs_len: usize,
    native_invocations_len: usize,
    lifecycle_frame: usize,
    refund: u64,
}

/// Concrete execution journal bound to one immutable reader generation.
pub struct ExecutionJournal<R> {
    reader: R,
    correction_stage: CorrectionStage,
    staged_storage: Option<fn(&R, JournalAddress) -> bool>,
    accounts: BTreeMap<JournalAddress, JournalAccount>,
    ordinary: BTreeMap<(JournalAddress, ConcreteStorageKey), StorageCell>,
    raw: BTreeMap<(JournalAddress, ConcreteStorageKey), NativeRawOperation>,
    borrowed_memory: crate::borrowed_memory::BorrowedMemory<(JournalAddress, ConcreteStorageKey)>,
    reported_input: BTreeMap<
        (JournalAddress, ConcreteStorageKey),
        (crate::contracts::NativeInvocationId, [u8; 32]),
    >,
    transient: BTreeMap<(JournalAddress, ConcreteStorageKey), [u8; 32]>,
    logs: Vec<ExecutionLog>,
    native_invocations: Vec<ConsensusNativeObservation>,
    refund: u64,
    undo: Vec<Undo>,
    checkpoints: Vec<CheckpointState>,
    next_checkpoint: u64,
    lifecycle_events: Vec<JournalLifecycleEvent>,
    lifecycle_token: Option<JournalReceiptToken>,
}

impl<R: ConcreteExecutionRead> ExecutionJournal<R> {
    /// Creates an empty transaction journal over one immutable concrete reader.
    pub fn new(reader: R) -> Self {
        Self::new_with_correction_stage(reader, CorrectionStage::Historical)
    }

    /// Creates a transaction journal with immutable isolated execution rules.
    ///
    /// The driver rejects a different profile identity before admission. No
    /// network or historical wrapper selects corrected rules automatically.
    pub fn new_with_correction_stage(reader: R, correction_stage: CorrectionStage) -> Self {
        Self {
            reader,
            correction_stage,
            staged_storage: None,
            accounts: BTreeMap::new(),
            ordinary: BTreeMap::new(),
            raw: BTreeMap::new(),
            borrowed_memory: Default::default(),
            reported_input: Default::default(),
            transient: BTreeMap::new(),
            logs: Vec::new(),
            native_invocations: Vec::new(),
            refund: 0,
            undo: Vec::new(),
            checkpoints: Vec::new(),
            next_checkpoint: 0,
            lifecycle_events: Vec::new(),
            lifecycle_token: None,
        }
    }

    /// Returns the construction-bound rule identity, retained across settlement.
    pub fn correction_stage(&self) -> CorrectionStage {
        self.correction_stage
    }

    /// Borrows the immutable reader fixed for this journal.
    pub fn reader(&self) -> &R {
        &self.reader
    }
}
