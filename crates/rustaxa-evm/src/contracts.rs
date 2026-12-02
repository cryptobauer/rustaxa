//! Execution-side contracts for Taraxa's concrete EVM backend.
//!
//! These types preserve the wider Go transaction/account domain above REVM's
//! 256-bit operand stack. They also keep application block history and native
//! business execution behind narrow ports. FinalChain remains responsible for
//! ordered inputs, native-kernel ownership, persistence approval and publication.

use num_bigint::BigUint;
use rustaxa_types::{
    FinalChainBlockNumber, FinalChainGas, FinalChainNonce, FinalChainTransactionPosition,
};

mod amounts;
mod native_invocation;
mod native_journal;
mod native_port;

pub(crate) use amounts::low_u256_word;
pub use amounts::{BalanceConversionError, ExecutionBalance, ExecutionGasPrice, ExecutionValue};
pub use native_invocation::{
    ConsensusNativeDisposition, ConsensusNativeObservation, NativeCallKind, NativeContractFailure,
    NativeGasQuote, NativeInvocation, NativeInvocationId, NativeStatus, StatelessGasQuote,
    StatelessInvocation, StatelessInvocationId,
};
pub use native_journal::{
    NativeJournalAccount, NativeJournalRead, NativeJournalReadError, NativeOrdinaryAccountMutation,
    NativeRawMutation, NativeRawOperation, NativeRawValue, NativeRawValueError,
};
pub use native_port::{
    NativeExecutionPort, NativeInputAlias, NativeInputAliasScope, NativeInputMutation,
    NativeInvocationResult, NativeOutcome, NativePortError, NativeResultValidationError,
};

#[cfg(test)]
mod tests;

/// Classification of one transaction in the ordered execution stream.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExecutionTransactionKind {
    /// A call to an externally owned account or bytecode/native contract.
    Call,
    /// Top-level contract creation.
    Create,
    /// Application-generated system transaction.
    System,
}

/// General transaction input consumed by the Taraxa envelope.
///
/// Nonce, gas price and value retain the reference widths. `canonical_rlp` is
/// optional because read-only simulations may not originate from a signed wire
/// envelope. Finalized adapters must supply it and bind `hash` to those bytes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExecutionTransaction {
    /// Position in the ordered period stream.
    pub position: FinalChainTransactionPosition,
    /// Canonical transaction hash or application-assigned simulation identity.
    pub hash: [u8; 32],
    /// Authoritative sender address.
    pub sender: [u8; 20],
    /// Receiver address; `None` selects top-level creation.
    pub receiver: Option<[u8; 20]>,
    /// Arbitrary-width transaction nonce.
    pub nonce: FinalChainNonce,
    /// Arbitrary-width price used by envelope charging.
    pub gas_price: ExecutionGasPrice,
    /// `u64` transaction gas cap.
    pub gas_limit: FinalChainGas,
    /// Arbitrary-width transferred value.
    pub value: ExecutionValue,
    /// Calldata or creation initcode.
    pub input: Vec<u8>,
    /// Canonical signed/system RLP when the request originates from a transaction.
    pub canonical_rlp: Option<Vec<u8>>,
    /// Call/create/system behavior selected by the application adapter.
    pub kind: ExecutionTransactionKind,
}

/// Immutable block facts used by one transaction execution.
///
/// Profile activation is derived separately from `period`; this type does not
/// select an Ethereum hardfork or grant authority to choose consensus inputs.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExecutionBlockContext {
    /// Finalized period being executed.
    pub period: FinalChainBlockNumber,
    /// Block author exposed by `COINBASE`.
    pub author: [u8; 20],
    /// Block timestamp exposed by `TIMESTAMP`.
    pub timestamp: u64,
    /// Block gas limit exposed by `GASLIMIT`.
    pub gas_limit: FinalChainGas,
    /// Chain identifier exposed by `CHAINID`.
    pub chain_id: u64,
    /// Arbitrary-width difficulty before its explicit EVM-word projection.
    pub difficulty: BigUint,
}

/// One ordered EVM log retained by a successful transaction/frame journal.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExecutionLog {
    /// Emitting account address.
    pub address: [u8; 20],
    /// Ordered event signature and indexed-argument topics.
    pub topics: Vec<[u8; 32]>,
    /// Unindexed log data.
    pub data: Vec<u8>,
}

/// Code/frame failure after transaction admission succeeded.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CodeExecutionError {
    /// The frame returned explicit REVERT data and retained unused gas.
    Revert,
    /// The frame exhausted its available gas.
    OutOfGas,
    /// The interpreter encountered an invalid instruction byte.
    InvalidOpcode(u8),
    /// Stack operands were unavailable.
    StackUnderflow,
    /// The EVM stack exceeded its limit.
    StackOverflow,
    /// A state-changing instruction violated effective static execution.
    StaticViolation,
    /// Call/create depth exceeded the Taraxa limit.
    Depth,
    /// CREATE/CREATE2 found nonzero nonce or nonempty code at the target.
    CreateCollision,
    /// Created runtime code exceeded the accepted size.
    ContractSize,
    /// Runtime-code deposit could not be paid from child gas.
    CodeDepositOutOfGas,
    /// A jump destination was invalid.
    InvalidJump,
    /// RETURNDATACOPY requested bytes outside the last call's return buffer.
    ReturnDataOutOfBounds,
    /// Go could not represent an opcode memory size as rounded 64-bit bytes.
    GasUintOverflow,
    /// A native contract returned its exact compatibility failure.
    Native(NativeContractFailure),
}

/// Result status for a transaction that passed consensus-envelope admission.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CodeExecutionStatus {
    /// Frame execution and settlement succeeded.
    Success,
    /// Frame execution failed after admission; output follows reference rules.
    Failure(CodeExecutionError),
}

/// Completed code/frame execution after envelope admission.
///
/// `gas_used` is settled transaction gas, not child supplied/remaining gas.
/// The separate [`ConsensusFailureResult`] type prevents code failures from
/// sharing an ambiguous error or charging path with admission failures.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExecutedTransactionResult {
    /// Code/frame completion status.
    pub status: CodeExecutionStatus,
    /// Settled gas charged to the transaction.
    pub gas_used: FinalChainGas,
    /// Gas returned by the settlement refund cap, distinct from the raw journal counter.
    pub refund_applied: FinalChainGas,
    /// Return or revert bytes retained by the reference settlement rule.
    pub output: Vec<u8>,
    /// Address attempted by top-level creation, including failed creation.
    pub attempted_contract_address: Option<[u8; 20]>,
    /// Logs surviving frame settlement.
    pub logs: Vec<ExecutionLog>,
}

/// Consensus/envelope failure before a normal code result is accepted.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConsensusFailure {
    /// Sender cannot pay the requested gas cap at the full gas price.
    InsufficientBalanceForGas,
    /// Transaction nonce is below the authoritative account nonce.
    NonceTooLow,
    /// Intrinsic gas calculation overflowed its `u64` domain.
    IntrinsicGasOverflow,
    /// Supplied gas is below intrinsic gas.
    IntrinsicGas,
    /// Caller cannot transfer the requested full-width value.
    InsufficientBalanceForTransfer,
}

/// Charged outcome for a consensus/envelope failure.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConsensusFailureResult {
    /// Stable failure classification used for compatibility mapping.
    pub error: ConsensusFailure,
    /// Gas charged by the exact pre/post-activation envelope rule.
    pub gas_used: FinalChainGas,
    /// Address derived before a top-level CREATE transfer/admission failure.
    pub attempted_contract_address: Option<[u8; 20]>,
    /// Compatibility output retained by the failed envelope path.
    pub output: Vec<u8>,
}

/// Mutually exclusive terminal transaction outcomes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TransactionExecutionResult {
    /// Transaction passed admission and produced a code/frame result.
    Executed(ExecutedTransactionResult),
    /// Transaction stopped in consensus/envelope admission.
    ConsensusFailure(ConsensusFailureResult),
}

/// Failure to load a canonical historical block hash from application state.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BlockHashReadError {
    /// The application does not retain the requested canonical block.
    HistoryUnavailable(FinalChainBlockNumber),
    /// Stored history failed structural or hash validation.
    Corrupt(String),
    /// Physical history access failed.
    Io(String),
}

impl std::fmt::Display for BlockHashReadError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "block hash read: {self:?}")
    }
}

impl std::error::Error for BlockHashReadError {}

/// Application-owned canonical block-hash access for the EVM `BLOCKHASH` opcode.
///
/// The host handles current/future periods and the protocol window as zero
/// without invoking this port. An in-window prior period must return its exact
/// hash or an infrastructure error; missing history must not silently become
/// zero after the host has established that the request is in range.
pub trait BlockHashRead {
    /// Loads one canonical, in-window prior-period hash.
    fn block_hash(&self, number: FinalChainBlockNumber) -> Result<[u8; 32], BlockHashReadError>;
}
