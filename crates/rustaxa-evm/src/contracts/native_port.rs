//! Prepared native execution and validation of its returned effects.

use rustaxa_types::{FinalChainGas, concrete_state::ConcreteStorageKey};

use super::{
    ExecutionLog, NativeGasQuote, NativeInvocation, NativeInvocationId, NativeJournalRead,
    NativeJournalReadError, NativeOrdinaryAccountMutation, NativeRawMutation, NativeStatus,
};

/// Completed admitted native invocation.
///
/// The adapter retains its staged semantic kernel state directly. No opaque
/// successor id can replace validation of these account/raw/log facts against
/// that domain state and the concrete projection at the period boundary.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NativeOutcome {
    /// Contract success/failure; both consume the quoted gas when invoked.
    pub status: NativeStatus,
    /// Gas charged by the native call. It must equal the accepted quote.
    pub gas_used: FinalChainGas,
    /// Contract return bytes.
    pub output: Vec<u8>,
    /// Ordered ordinary-account effects applied through the frame journal.
    pub account_mutations: Vec<NativeOrdinaryAccountMutation>,
    /// Ordered historically irreversible raw effects.
    pub raw_mutations: Vec<NativeRawMutation>,
    /// Logs applied through the ordinary frame journal.
    pub logs: Vec<ExecutionLog>,
    /// Optional stable diagnostic for observation only, never a consensus input.
    pub diagnostic: Option<String>,
}

/// Result of the mutating native invocation phase.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum NativeInvocationResult {
    /// Supplied gas was below the prepared quote. The port made no business,
    /// account, raw or log mutation; reference-shaped preparation cache remains.
    InsufficientGas {
        /// Current required gas returned for settlement and diagnostics.
        required_gas: FinalChainGas,
    },
    /// The native kernel ran exactly once and returned its complete effects.
    Completed(NativeOutcome),
}

/// Infrastructure or contract-integrity failure at the native port boundary.
///
/// Returning this error aborts the pending period. Implementations must expose
/// no partial semantic or concrete mutation when returning an error.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum NativePortError {
    /// Invocation identity was not the next task-local sequence.
    OutOfSequence {
        /// Sequence expected by the staged native session.
        expected: u64,
        /// Sequence supplied by the executor.
        actual: u64,
    },
    /// The quote changed before invocation or did not describe the request.
    QuoteMismatch,
    /// The authoritative current journal could not be read safely.
    Journal(NativeJournalReadError),
    /// The corrected slashing kernel reached malformed nested proof RLP.
    MalformedNestedSlashingProof(String),
    /// Native semantic state was unavailable or inconsistent.
    Domain(String),
    /// Physical adapter execution failed.
    Infrastructure(String),
}

impl std::fmt::Display for NativePortError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "native execution port: {self:?}")
    }
}

/// Lifetime admitted for retained native input spans.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NativeInputAliasScope {
    /// Caller memory cannot survive this transaction's settlement boundary.
    OwnedInputOnly,
    /// The transaction journal tracks writes to the retained input through settlement.
    SharedJournal,
}

/// A native raw Put that retained a span of its borrowed invocation input.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NativeInputAlias {
    /// Lifetime required by the native session owner.
    pub scope: NativeInputAliasScope,
    /// Native storage account.
    pub address: [u8; 20],
    /// Exact raw storage key.
    pub key: ConcreteStorageKey,
    /// First byte in the completed invocation input.
    pub offset: usize,
    /// Length of the retained input span.
    pub length: usize,
}

/// A precompile mutation of its borrowed input, separate from immutable
/// transaction bytes and from return data copied by the caller frame.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NativeInputMutation {
    /// Offset in the completed invocation's input slice.
    pub offset: usize,
    /// Required original byte.
    pub expected: u8,
    /// Replacement byte.
    pub replacement: u8,
}

impl std::error::Error for NativePortError {}

/// Staged FinalChain-native execution used by the EVM frame driver.
///
/// [`NativeExecutionPort::prepare`] may perform the reference's lazy semantic
/// cache initialization, but must not emit business/account/raw/log mutations.
/// That reference-shaped cache is separate from journal account lifecycle and
/// may survive frame rollback or removal of a newly created account. `invoke`
/// validates the exact invocation and prepared quote. Insufficient gas prevents
/// the business kernel and all returned mutations while retaining preparation
/// cache. A completed call advances staged semantic state once and returns
/// ordinary effects for the frame journal plus historically irreversible raw
/// effects. Any integrity/infrastructure error aborts the whole pending period;
/// exact native serialization and cache lifecycle remain an S5 adapter concern.
pub trait NativeExecutionPort {
    /// Returns a construction-bound identity when the port supports corrections.
    /// Stage five requires this binding; older port contracts retain the default.
    fn correction_stage(&self) -> Option<crate::profile::CorrectionStage> {
        None
    }

    /// Returns retained input spans before input_mutations consumes completion.
    fn input_aliases(
        &mut self,
        _id: NativeInvocationId,
    ) -> Result<Vec<NativeInputAlias>, NativePortError> {
        Ok(Vec::new())
    }

    /// Returns effects for the exact completed invocation. Ports with immutable
    /// input semantics retain the empty default. Never return stale effects.
    fn input_mutations(
        &mut self,
        _id: NativeInvocationId,
    ) -> Result<Vec<NativeInputMutation>, NativePortError> {
        Ok(Vec::new())
    }

    /// Prepares reference cache and computes gas against the authoritative journal.
    fn prepare(
        &mut self,
        invocation: &NativeInvocation,
        journal: &dyn NativeJournalRead,
    ) -> Result<NativeGasQuote, NativePortError>;

    /// Runs one prepared invocation or reports insufficient gas without business mutation.
    fn invoke(
        &mut self,
        invocation: &NativeInvocation,
        quote: NativeGasQuote,
        journal: &dyn NativeJournalRead,
    ) -> Result<NativeInvocationResult, NativePortError>;
}

/// Failure to reconcile a native result with its request and prepared quote.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NativeResultValidationError {
    /// The quote was prepared for a different invocation identity.
    InvocationMismatch,
    /// The result classified a funded call as insufficient or an unfunded call as completed.
    AdmissionMismatch,
    /// A completed call did not charge exactly the quoted required gas.
    ChargedGasMismatch,
    /// The insufficient-gas result did not echo the accepted required gas.
    RequiredGasMismatch,
}

impl std::fmt::Display for NativeResultValidationError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "native result validation: {self:?}")
    }
}

impl std::error::Error for NativeResultValidationError {}

impl NativeInvocationResult {
    /// Validates gas admission/charging before the frame applies any returned effect.
    pub fn validate<I: Eq>(
        &self,
        invocation: &NativeInvocation<I>,
        quote: NativeGasQuote<I>,
    ) -> Result<(), NativeResultValidationError> {
        self.validate_gas(&invocation.id, invocation.supplied_gas, quote)
    }

    /// Checks the identity and gas retained by a caller that transferred its input.
    pub(crate) fn validate_gas<I: Eq>(
        &self,
        id: &I,
        supplied_gas: FinalChainGas,
        quote: NativeGasQuote<I>,
    ) -> Result<(), NativeResultValidationError> {
        if &quote.invocation != id {
            return Err(NativeResultValidationError::InvocationMismatch);
        }
        let sufficiently_funded = supplied_gas >= quote.required_gas;
        match self {
            Self::InsufficientGas { required_gas } => {
                if sufficiently_funded {
                    return Err(NativeResultValidationError::AdmissionMismatch);
                }
                if *required_gas != quote.required_gas {
                    return Err(NativeResultValidationError::RequiredGasMismatch);
                }
            }
            Self::Completed(outcome) => {
                if !sufficiently_funded {
                    return Err(NativeResultValidationError::AdmissionMismatch);
                }
                if outcome.gas_used != quote.required_gas {
                    return Err(NativeResultValidationError::ChargedGasMismatch);
                }
            }
        }
        Ok(())
    }
}
