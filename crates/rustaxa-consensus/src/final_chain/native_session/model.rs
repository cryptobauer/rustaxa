//! Request, state read, and result types for one native invocation.

use super::*;

/// Arbitrary-width unsigned value carried by a native child call.
///
/// Payability and admission checks use the complete value. `delegate` passes
/// these exact bytes to the existing DPoS kernel; values outside that kernel's
/// native `u256` domain fail explicitly instead of being narrowed.
#[repr(transparent)]
#[derive(Clone, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct FinalChainNativeValue(BigUint);

impl FinalChainNativeValue {
    /// Wraps an arbitrary-width unsigned call value.
    pub fn new(value: BigUint) -> Self {
        Self(value)
    }

    /// Borrows the complete unsigned value.
    pub fn value(&self) -> &BigUint {
        &self.0
    }

    /// Reports whether the complete value is zero.
    pub fn is_zero(&self) -> bool {
        self.0 == BigUint::default()
    }
}

/// Monotonic identity of one native call in a pending period.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct FinalChainNativeInvocationId {
    /// Ordered transaction containing the call.
    pub transaction: FinalChainTransactionPosition,
    /// Zero-based native-port call sequence across the pending period.
    pub sequence: u64,
}

/// CALL-family operation presented to the FinalChain native session.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FinalChainNativeCallKind {
    /// Ordinary CALL.
    Call,
    /// CALLCODE using the current caller account as its execution context.
    CallCode,
    /// DELEGATECALL using the inherited caller and value.
    DelegateCall,
    /// STATICCALL, including the historical native-mutation exception.
    StaticCall,
}

/// Immutable facts bound by native preparation and invocation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FinalChainNativeRequest {
    /// Monotonic pending-period invocation identity.
    pub id: FinalChainNativeInvocationId,
    /// Pending FinalChain period whose native rules apply.
    pub period: FinalChainBlockNumber,
    /// Zero-based EVM frame depth, retained in the exact request binding.
    pub depth: u16,
    /// CALL-family operation used to reach native code.
    pub kind: FinalChainNativeCallKind,
    /// Effective static mode inherited from enclosing frames.
    pub is_static: bool,
    /// Effective native method caller.
    pub caller: [u8; 20],
    /// Native code address selected by dispatch.
    pub contract: [u8; 20],
    /// Account whose state is the call context.
    pub state_address: [u8; 20],
    /// Complete unsigned CALL value.
    pub value: FinalChainNativeValue,
    /// Exact ABI input.
    pub input: Vec<u8>,
    /// Child/action gas supplied by the frame driver.
    pub supplied_gas: FinalChainGas,
}

impl FinalChainNativeRequest {
    pub(crate) fn has_valid_state_context(&self) -> bool {
        match self.kind {
            FinalChainNativeCallKind::Call | FinalChainNativeCallKind::StaticCall => {
                self.state_address == self.contract
            }
            FinalChainNativeCallKind::CallCode => {
                self.depth > 0 && self.state_address == self.caller
            }
            FinalChainNativeCallKind::DelegateCall => self.depth > 0,
        }
    }
}

/// Action-gas requirement bound to one exact native request.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FinalChainNativeGasQuote {
    /// Invocation whose preparation produced this quote.
    pub invocation: FinalChainNativeInvocationId,
    /// Native action gas required for invocation.
    pub required_gas: FinalChainGas,
}

/// An operation observed at the native staging boundary.
#[derive(Clone, Debug)]
pub enum FinalChainNativeStageEvent<'a> {
    /// The native prepare or admitted invoke phase begins or ends.
    Phase { prepare: bool, begin: bool },
    /// A source-owned reward preflight, distribution, or deferred phase.
    RewardPhase {
        kind: u8,
        period: u64,
        ordinal: u64,
        begin: bool,
    },
    /// A source-owned validator-map boundary and its actual iteration.
    RewardMap {
        begin: bool,
        map_scope: bool,
        address: [u8; 20],
        ordinal: u64,
    },
    /// Existence checked by the actual validator reward branch.
    RewardValidatorExists { address: [u8; 20], exists: bool },
    /// Fee value from the actual decoded validator statistics.
    RewardFeeSource { address: [u8; 20], value: [u8; 32] },
    /// The actual disabled reward branch and its ordered source periods.
    RewardDisabled { period: u64, sources: &'a [u64] },
    /// An account value read by the staged operation.
    AccountRead {
        address: [u8; 20],
        account: &'a FinalChainNativeAccount,
    },
    /// An account-existence check used to select a source path.
    AccountProbe {
        address: [u8; 20],
        account: &'a FinalChainNativeAccount,
        /// Zero identifies cleanup, one identifies claim qualification, and two identifies a mutation prior.
        purpose: u8,
    },
    /// An ordinary account operation staged by the native kernel.
    AccountWrite(&'a FinalChainNativeOrdinaryMutation),
    /// An exact raw value read by the staged operation.
    RawRead {
        address: [u8; 20],
        key: ConcreteStorageKey,
        value: &'a ConcreteRead<Vec<u8>>,
        /// Whether this read is consumed by the kernel rather than used to bind a write.
        semantic: bool,
    },
    #[cfg(feature = "synthetic-fixtures")]
    SlashingCurrentGet {
        begin: bool,
        purpose: u8,
        key: ConcreteStorageKey,
        expected: &'a [u8],
    },
    /// The actual selected slashing eligibility list and retained view, when observed.
    #[cfg(feature = "synthetic-fixtures")]
    SlashingDelayedList {
        origin: u8,
        selected_period: Option<u64>,
        retained_identity: Option<rustaxa_types::concrete_state::ConcreteStateIdentity>,
        validators: &'a [[u8; 20]],
        proof_status: u8,
        proof_validators: &'a [[u8; 20]],
    },
    /// An exact raw operation staged by the native kernel.
    RawWrite(&'a FinalChainNativeRawMutation),
}

/// Exact current-state access required by the bounded native session.
///
/// Implementations expose authoritative ordinary account facts and the current
/// raw lane, including earlier same-period native puts and tombstones. Reads
/// must observe all preceding journal effects. Errors abort the pending period;
/// they are never converted to absence.
pub trait FinalChainNativeStateRead {
    /// Reads a retained input span even when its account is not visible.
    fn borrowed_raw_storage(
        &self,
        _address: [u8; 20],
        _key: &ConcreteStorageKey,
    ) -> Option<Vec<u8>> {
        None
    }

    /// Observes an actual staged operation when a caller requests it.
    fn observe_stage(&self, _event: FinalChainNativeStageEvent<'_>) {}

    /// Loads exact current ordinary-account facts for one native kernel read.
    ///
    /// The default keeps the original `setCommission`-only readers source
    /// compatible. Account-consuming operations fail explicitly instead of
    /// interpreting an unavailable read as an absent account.
    fn account(
        &self,
        _address: [u8; 20],
    ) -> std::result::Result<FinalChainNativeAccount, FinalChainNativeStateReadError> {
        Err(FinalChainNativeStateReadError::Invariant(
            "current native account reads are unavailable".to_owned(),
        ))
    }

    /// Loads one native logical storage key from the current raw lane.
    fn raw_storage(
        &self,
        address: [u8; 20],
        key: &ConcreteStorageKey,
    ) -> std::result::Result<ConcreteRead<Vec<u8>>, FinalChainNativeStateReadError>;
}

/// Failure to read authoritative current state for native preparation or invocation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FinalChainNativeStateReadError {
    /// The immutable concrete-state fallback failed.
    State(ConcreteReadError),
    /// Current journal overlays or lifecycle facts are inconsistent.
    Invariant(String),
}

impl std::fmt::Display for FinalChainNativeStateReadError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "FinalChain native state read: {self:?}")
    }
}

impl std::error::Error for FinalChainNativeStateReadError {}

impl From<ConcreteReadError> for FinalChainNativeStateReadError {
    fn from(error: ConcreteReadError) -> Self {
        Self::State(error)
    }
}

/// Contract-level status of one admitted native operation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FinalChainNativeStatus {
    /// The business mutation succeeded.
    Success,
    /// The native contract rejected the operation under normal semantics.
    ContractFailure {
        /// Exact legacy diagnostic exposed by native call execution.
        error: String,
    },
}

/// Lifetime admitted for retained native input spans.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FinalChainNativeInputAliasScope {
    /// Caller memory cannot survive this transaction's settlement boundary.
    OwnedInputOnly,
    /// The transaction journal tracks writes to the retained input through settlement.
    SharedJournal,
}

/// A native raw Put that retained a span of its borrowed invocation input.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FinalChainNativeInputAlias {
    /// Lifetime required by the native session owner.
    pub scope: FinalChainNativeInputAliasScope,
    /// Native storage account.
    pub address: [u8; 20],
    /// Exact raw storage key.
    pub key: ConcreteStorageKey,
    /// First byte in the completed invocation input.
    pub offset: usize,
    /// Length of the retained input span.
    pub length: usize,
}

/// One mutation of the Go precompile's borrowed input slice. This never changes
/// canonical signed bytes or the immutable completed invocation identity.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FinalChainNativeInputMutation {
    /// Byte offset within the exact invocation input.
    pub offset: usize,
    /// Byte observed before the mutation.
    pub expected: u8,
    /// Byte stored by the precompile.
    pub replacement: u8,
}

/// Complete result of an admitted native operation.
///
/// Ordered raw mutations survive ordinary EVM frame rollback. Account
/// mutations and logs belong to the enclosing ordinary frame and are discarded
/// when that frame reverts. Business failure exposes none of these effects.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FinalChainNativeOutcome {
    /// Business status returned by the reused FinalChain kernel.
    pub status: FinalChainNativeStatus,
    /// Native action gas charged by the admitted call.
    pub gas_used: FinalChainGas,
    /// Native return bytes.
    pub output: Vec<u8>,
    /// Ordered ordinary account effects owned by the enclosing EVM frame.
    pub account_mutations: Vec<FinalChainNativeOrdinaryMutation>,
    /// Ordered exact raw replacements. This is empty on business failure.
    pub raw_mutations: Vec<FinalChainNativeRawMutation>,
    /// Ordered EVM-compatible logs. These are empty on business failure.
    pub logs: Vec<FinalChainCallLog>,
}

/// Terminal result of the invocation phase.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FinalChainNativeInvocationResult {
    /// Supplied child gas was below the prepared requirement. No kernel ran and
    /// no effect was produced.
    InsufficientGas {
        /// Required native gas returned to the frame driver.
        required_gas: FinalChainGas,
    },
    /// The request completed as a success or ordinary contract failure.
    Completed(FinalChainNativeOutcome),
}

/// Integrity or sequencing failure at the staged native boundary.
///
/// State-read, raw-integrity, kernel and serializer failures poison the session
/// and expose no partial semantic or raw mutation. Request/order/unsupported
/// errors occur before preparation. A quote mismatch retains the original
/// preparation so its exact request can still invoke it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FinalChainNativeSessionError {
    /// A prior integrity or infrastructure failure invalidated the session.
    Aborted,
    /// The requested parent is not the currently selected finalized head.
    ParentMismatch {
        /// Finalized parent requested by the caller.
        expected: FinalChainBlockNumber,
        /// Current finalized head observed by FinalChain.
        actual: FinalChainBlockNumber,
    },
    /// The pending period is not exactly one after its finalized parent.
    PendingPeriodMismatch,
    /// The specialized measured adapter requires Cornus native behavior.
    PreCornusUnsupported,
    /// Neither the legacy Cornus scope nor the Magnolia layout is active.
    PreMagnoliaUnsupported,
    /// Reward-claim storage behavior outside the source-proven staged slice.
    ClaimsScopeUnsupported,
    /// Historical simulation requested state beyond the committed finalized head.
    HistoricalPeriodNotFinalized {
        /// Historical period requested by the simulation caller.
        requested: FinalChainBlockNumber,
        /// Finalized head observed when the disposable session was created.
        finalized_head: FinalChainBlockNumber,
    },
    /// A request targeted a different pending period.
    PeriodMismatch,
    /// The request sequence is not the next session sequence.
    OutOfSequence {
        /// Sequence expected by the session.
        expected: u64,
        /// Sequence supplied by the request.
        actual: u64,
    },
    /// Preparation was attempted while a prior quote remained outstanding.
    QuoteOutstanding,
    /// Invocation was attempted without a prepared request.
    NotPrepared,
    /// Invocation request or quote differs from the exact prepared values.
    QuoteMismatch,
    /// This bounded session does not support the requested CALL-family kind.
    UnsupportedCallKind,
    /// The code or state address is outside the bounded DPoS route.
    UnsupportedAddress,
    /// The ABI input is outside the selected staged operation set.
    UnsupportedOperation,
    /// Authoritative current state could not be read safely.
    StateRead(FinalChainNativeStateReadError),
    /// Rewards require the request identity retained by the bound constructor.
    UnboundRewards,
    /// The opaque rewards plan belongs to another request or period.
    RewardsPlanMismatch,
    /// The terminal rewards phase was already completed.
    RewardsAlreadyFinished,
    /// The prepared rewards profile is outside this first bounded adapter.
    RewardsScopeUnsupported,
    /// The selected custody transition is outside this first bounded adapter.
    CustodyScopeUnsupported,
    /// Current raw bytes do not exactly encode the staged semantic state.
    RawIntegrity(String),
    /// The corrected slashing kernel reached malformed nested proof RLP.
    MalformedNestedSlashingProof(String),
    /// Existing FinalChain state or kernel execution failed.
    Domain(String),
}

impl std::fmt::Display for FinalChainNativeSessionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "FinalChain native session: {self:?}")
    }
}

impl std::error::Error for FinalChainNativeSessionError {}

impl From<FinalChainNativeStateReadError> for FinalChainNativeSessionError {
    fn from(error: FinalChainNativeStateReadError) -> Self {
        Self::StateRead(error)
    }
}
