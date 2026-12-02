//! Native call identity, gas quotation and execution observations.

use rustaxa_types::{FinalChainBlockNumber, FinalChainGas, FinalChainTransactionPosition};

use super::{CodeExecutionStatus, ExecutionLog, ExecutionValue};

/// Monotonic identity of a consensus-native call in one pending period.
///
/// The identity is for ordering and audit facts. It does not authorize retries,
/// cache outcomes or substitute for validating returned raw/domain mutations.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct NativeInvocationId {
    /// Ordered transaction containing the call.
    pub transaction: FinalChainTransactionPosition,
    /// Zero-based DPoS/slashing sequence across the pending period. Stateless
    /// precompiles never occupy this concrete-observer sequence.
    pub sequence: u64,
}

/// Identity of a stateless precompile attempt within one top-level execution.
///
/// This identity binds pure-operation quotes only. It cannot enter the consensus
/// port or select a persisted concrete invocation. Frame rollback does not rewind
/// the ordinal; a new top-level execution starts its own ordinal at zero.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct StatelessInvocationId {
    /// Ordered transaction containing this top-level execution.
    pub transaction: FinalChainTransactionPosition,
    /// Zero-based stateless attempt ordinal within that execution.
    pub ordinal: u64,
}

/// CALL-family operation that reached a native contract address.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NativeCallKind {
    /// Ordinary CALL.
    Call,
    /// CALLCODE with caller storage/address context.
    CallCode,
    /// DELEGATECALL with inherited caller and value.
    DelegateCall,
    /// STATICCALL. Historical native mutation exceptions remain profile-owned.
    StaticCall,
}

/// Immutable facts used to quote and execute one native invocation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NativeInvocation<I = NativeInvocationId> {
    /// Identity in the selected consensus or stateless namespace.
    pub id: I,
    /// Historical period used to select native rules and encodings.
    pub period: FinalChainBlockNumber,
    /// Zero-based frame depth.
    pub depth: u16,
    /// CALL-family operation that selected the contract.
    pub kind: NativeCallKind,
    /// Effective static mode inherited from all enclosing frames.
    pub is_static: bool,
    /// Effective caller supplied to the native business method.
    pub caller: [u8; 20],
    /// Native code/precompile address used for dispatch.
    pub contract: [u8; 20],
    /// Account address whose ordinary state is the call context.
    pub state_address: [u8; 20],
    /// Full call value before EVM-word projection.
    pub value: ExecutionValue,
    /// ABI input bytes.
    pub input: Vec<u8>,
    /// Child/action gas supplied by frame settlement.
    pub supplied_gas: FinalChainGas,
}

/// Prepared gas requirement bound to one exact native invocation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NativeGasQuote<I = NativeInvocationId> {
    /// Invocation whose historical native preparation produced this quote.
    pub invocation: I,
    /// Gas charged when the quoted native invocation is admitted.
    pub required_gas: FinalChainGas,
}

/// Complete immutable stateless facts, with a distinct quote-identity namespace.
///
/// ```compile_fail
/// use rustaxa_evm::contracts::{NativeInvocation, StatelessInvocation};
/// fn cannot_enter_consensus_port(value: StatelessInvocation) -> NativeInvocation {
///     value
/// }
/// ```
pub type StatelessInvocation = NativeInvocation<StatelessInvocationId>;

/// Gas quote bound to a stateless attempt, never to a consensus invocation.
pub type StatelessGasQuote = NativeGasQuote<StatelessInvocationId>;

/// Observed rollback disposition of a reached consensus-native call.
/// These facts describe execution only and confer no publication authority.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConsensusNativeDisposition {
    /// Neither the native call nor an enclosing frame has reverted.
    Normal,
    /// The native call failed, including insufficient quoted action gas.
    OwnFrameReverted,
    /// A successful native call was enclosed by a subsequently reverted frame.
    OuterFrameReverted,
}

/// Exact consensus-native execution facts retained across ordinary rollback.
///
/// Output and invocation-local logs retain their original bytes even when logs
/// disappear from the receipt. Raw/semantic effects have their own lifetime;
/// disposition does not assert that every such effect survived account deletion.
/// Only validated, completed port attempts produce observations. Infrastructure
/// failure aborts the whole pending execution instead of publishing partial facts.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConsensusNativeObservation {
    /// Full invocation in the consensus-only identity namespace.
    pub invocation: NativeInvocation,
    /// Accepted native action quote, independent of CALL/envelope overhead.
    pub required_gas: FinalChainGas,
    /// Charged native action gas; zero when the quote was not funded.
    pub gas_used: FinalChainGas,
    /// Exact success or typed native/out-of-gas failure.
    pub status: CodeExecutionStatus,
    /// Native return bytes, retained even for a failed call.
    pub output: Vec<u8>,
    /// Invocation-local logs before own/enclosing frame rollback.
    pub logs: Vec<ExecutionLog>,
    /// Monotonic rollback classification; own failure is never overwritten.
    pub disposition: ConsensusNativeDisposition,
}

/// Exact compatibility failure returned by a native business method.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NativeContractFailure {
    /// Reference-compatible error payload retained for receipt/result mapping.
    pub error: String,
}

/// Contract-level completion of a native business method.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum NativeStatus {
    /// The method succeeded and its returned mutations are valid.
    Success,
    /// The method rejected input/state under normal contract semantics.
    ContractFailure(NativeContractFailure),
}
