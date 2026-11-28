//! Bounded top-level Taraxa bytecode execution through REVM.
//!
//! This driver composes the reviewed envelope, profile and journal for an
//! ordinary top-level CALL or CREATE. It executes real REVM legacy bytecode,
//! drives nested ordinary CALL/CREATE frames iteratively, and settles interpreter
//! gas/refunds once. The default entry points keep native dispatch unavailable;
//! explicit opt-in entry points accept a consensus-native port and period-local
//! sequence. They also route stateless addresses 1–9 and profile-selected BLS,
//! P-256 and Falcon without using that port or sequence. SELFDESTRUCT uses the
//! journal-owned historical lifecycle.
//!
//! CALL-family opcode preparation reads authoritative account metadata while
//! deferring referenced code bytes. The driver applies Taraxa's depth and
//! balance pre-entry checks first, then loads and validates code before any
//! child interpreter starts. EXTCODE operations continue to use the host's
//! immediate authoritative code path.

use crate::contracts::{
    CodeExecutionStatus, ExecutionTransactionKind, NativeExecutionPort, NativeInvocationId,
    NativePortError, NativeResultValidationError, StatelessInvocationId,
};
use crate::envelope::{EnvelopeError, FrameSettlementStatus};
use crate::host::HostError;
use crate::journal::{ExecutionJournal, JournalCheckpoint, JournalError};
use crate::native::{NativeAdapterError, NativeFrameOutcome};
use crate::profile::{CorrectionStage, TaraxaProfile};
use revm::interpreter::interpreter::EthInterpreter;
use revm::interpreter::{InstructionResult, Interpreter};
use revm::primitives::U256;
use rustaxa_types::concrete_state::execution::ConcreteExecutionRead;
use stateless_dispatch::StatelessPrecompile;

mod call_frame;
mod create_frame;
mod entrypoints;
mod frame_result;
mod frame_trace;
mod interpreter;
mod opcode_trace;
mod openethereum;
mod root_frame;
mod stateless_dispatch;

pub use entrypoints::{
    execute_top_level_call, execute_top_level_call_with_native, execute_top_level_call_with_trace,
    execute_top_level_create, execute_top_level_create_with_native,
    execute_top_level_create_with_trace, execute_top_level_system_call_with_native,
};
pub(crate) use root_frame::{execute_admitted_call, execute_admitted_create};
pub use stateless_dispatch::is_active_stateless_precompile;

/// Kind of interpreter frame request not yet implemented by this bounded driver.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PendingFrameKind {
    /// A CALL-family action could not be routed by the configured native boundary.
    Call,
    /// A CREATE-family action could not be represented by the iterative driver.
    Create,
    /// An empty frame request is not valid for this execution path.
    Empty,
}

/// Failure outside normal consensus or bytecode completion.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ExecutionDriverError {
    /// Journal and interpreter rules differ; no admission or effects occurred.
    CorrectionStageMismatch {
        /// Immutable journal rule identity.
        journal: CorrectionStage,
        /// Requested interpreter rule identity.
        profile: CorrectionStage,
    },
    /// Envelope admission or settlement could not mutate the journal safely.
    Envelope(EnvelopeError),
    /// A direct frame mutation/checkpoint operation failed.
    Journal(JournalError),
    /// The host could not load or mutate authoritative state.
    Host(HostError),
    /// This slice executes ordinary top-level calls only.
    UnsupportedTransactionKind(ExecutionTransactionKind),
    /// System facts or bytes differ from the application's exact bound plan.
    InvalidSystemTransaction(String),
    /// A native/precompile target requires the later typed native dispatcher.
    NativeCallUnavailable { address: [u8; 20] },
    /// A consensus-native classifier selected an address outside the complete native set.
    NativeClassifierMismatch { address: [u8; 20] },
    /// A reviewed stateless address was also selected by the consensus-native classifier.
    NativeClassifierOverlap { address: [u8; 20] },
    /// The period-local native sequence was used with another pending period.
    NativeSequencePeriod {
        /// Period bound to the sequence owner.
        expected: rustaxa_types::FinalChainBlockNumber,
        /// Period supplied by the execution block.
        observed: rustaxa_types::FinalChainBlockNumber,
    },
    /// The period-local consensus-native sequence cannot advance further.
    NativeSequenceOverflow,
    /// A transaction-local stateless invocation ordinal cannot advance further.
    StatelessOrdinalOverflow,
    /// Native preparation, execution or effect application failed.
    Native(NativeAdapterError),
    /// A stateless helper could not prepare or execute safely.
    Stateless(NativePortError),
    /// A stateless helper returned a result inconsistent with its exact quote.
    StatelessResult(NativeResultValidationError),
    /// A stateless helper returned state or log effects outside its pure contract.
    StatelessEffects { address: [u8; 20] },
    /// REVM yielded a malformed or explicitly unsupported frame action.
    PendingFrameUnavailable(PendingFrameKind),
    /// REVM returned a terminal category that has no reviewed Taraxa mapping yet.
    UnsupportedTerminal(String),
    /// The pinned reference would panic for this opcode; discard the session.
    ReferenceInstructionPanic(u8),
    /// A successful root delta would make the cumulative journal refund negative.
    NegativeRootRefund(i64),
    /// The bounded observer cannot prove the reference facts for this instruction path.
    TraceFactUnavailable {
        /// Opcode whose fact boundary is unsupported.
        opcode: u8,
        /// REVM result observed without interpreting it as a Go trace cost.
        result: InstructionResult,
    },
    /// An admitted instruction's actual gas movement could not form an exact cost.
    TraceGasInconsistent {
        /// Opcode whose gas facts were inconsistent.
        opcode: u8,
        /// Gas before the instruction.
        before: u64,
        /// Gas after the instruction.
        after: u64,
    },
    /// The traced interpreter exposed a refund value Go cannot represent.
    TraceNegativeRefund {
        /// Opcode at the capture boundary.
        opcode: u8,
        /// Signed REVM refund delta for this root execution.
        refund: i64,
        /// Cumulative refund retained before this root execution.
        base_refund: u64,
    },
    /// The interpreter memory shrank across an opcode capture boundary.
    TraceMemoryShrank {
        /// Opcode at the capture boundary.
        opcode: u8,
        /// Memory length before execution.
        before: usize,
        /// Memory length after execution.
        after: usize,
    },
    /// A driver depth cannot be represented by the pinned Go callback type.
    TraceDepthOverflow(usize),
}

/// Application/profile-owned classification of native/precompile addresses.
pub trait NativeAddressClassifier {
    /// Returns whether `address` is native at the supplied finalized period.
    fn is_native_address(
        &self,
        period: rustaxa_types::FinalChainBlockNumber,
        address: [u8; 20],
    ) -> bool;
}

pub(crate) struct NativeExecution<'a> {
    consensus_addresses: &'a dyn NativeAddressClassifier,
    port: &'a mut dyn NativeExecutionPort,
    sequence: &'a mut PeriodConsensusSequence,
    stateless_sequence: TransactionStatelessSequence,
}

impl<'a> NativeExecution<'a> {
    pub(crate) fn new(
        consensus_addresses: &'a dyn NativeAddressClassifier,
        port: &'a mut dyn NativeExecutionPort,
        sequence: &'a mut PeriodConsensusSequence,
    ) -> Self {
        Self {
            consensus_addresses,
            port,
            sequence,
            stateless_sequence: TransactionStatelessSequence::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum NativeRoute {
    Ordinary,
    Consensus,
    Stateless(StatelessPrecompile),
    Unsupported,
}

#[derive(Debug, Default, Eq, PartialEq)]
struct TransactionStatelessSequence {
    next_ordinal: u64,
}

impl TransactionStatelessSequence {
    fn allocate(
        &mut self,
        transaction: rustaxa_types::FinalChainTransactionPosition,
    ) -> Result<StatelessInvocationId, ExecutionDriverError> {
        let ordinal = self.next_ordinal;
        self.next_ordinal = ordinal
            .checked_add(1)
            .ok_or(ExecutionDriverError::StatelessOrdinalOverflow)?;
        Ok(StatelessInvocationId {
            transaction,
            ordinal,
        })
    }
}

/// Checks rule identity before admission or any execution side effect.
pub(crate) fn validate_profile<R: ConcreteExecutionRead>(
    journal: &ExecutionJournal<R>,
    profile: TaraxaProfile,
) -> Result<(), ExecutionDriverError> {
    if journal.correction_stage() != profile.correction_stage() {
        return Err(ExecutionDriverError::CorrectionStageMismatch {
            journal: journal.correction_stage(),
            profile: profile.correction_stage(),
        });
    }
    Ok(())
}

fn validate_native_period(
    sequence: &PeriodConsensusSequence,
    period: rustaxa_types::FinalChainBlockNumber,
) -> Result<(), ExecutionDriverError> {
    if sequence.period != period {
        return Err(ExecutionDriverError::NativeSequencePeriod {
            expected: sequence.period,
            observed: period,
        });
    }
    Ok(())
}

fn classify_native<N: NativeAddressClassifier>(
    all_native_addresses: &N,
    native: Option<&NativeExecution<'_>>,
    period: rustaxa_types::FinalChainBlockNumber,
    address: [u8; 20],
    profile: TaraxaProfile,
) -> Result<NativeRoute, ExecutionDriverError> {
    let all_native = all_native_addresses.is_native_address(period, address);
    let consensus_native = native.is_some_and(|execution| {
        execution
            .consensus_addresses
            .is_native_address(period, address)
    });
    if consensus_native && !all_native {
        return Err(ExecutionDriverError::NativeClassifierMismatch { address });
    }
    let stateless = if native.is_some() && all_native {
        StatelessPrecompile::at_address(address, profile)
    } else {
        None
    };
    if consensus_native && stateless.is_some() {
        return Err(ExecutionDriverError::NativeClassifierOverlap { address });
    }
    Ok(if consensus_native {
        NativeRoute::Consensus
    } else if let Some(primitive) = stateless {
        NativeRoute::Stateless(primitive)
    } else if all_native {
        NativeRoute::Unsupported
    } else {
        NativeRoute::Ordinary
    })
}

fn native_frame_status(outcome: &NativeFrameOutcome) -> FrameSettlementStatus {
    match &outcome.status {
        CodeExecutionStatus::Success => FrameSettlementStatus::Success,
        CodeExecutionStatus::Failure(error) => FrameSettlementStatus::CodeFailure(error.clone()),
    }
}

impl std::fmt::Display for ExecutionDriverError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "execution driver: {self:?}")
    }
}

impl std::error::Error for ExecutionDriverError {}

impl From<EnvelopeError> for ExecutionDriverError {
    fn from(error: EnvelopeError) -> Self {
        Self::Envelope(error)
    }
}

impl From<JournalError> for ExecutionDriverError {
    fn from(error: JournalError) -> Self {
        Self::Journal(error)
    }
}

impl From<NativeAdapterError> for ExecutionDriverError {
    fn from(error: NativeAdapterError) -> Self {
        Self::Native(error)
    }
}

/// Monotonic consensus-native invocation identity within one pending period.
///
/// Frame checkpoints never rewind this owner. Depth/funds pre-entry rejection
/// does not allocate an identity; quote out-of-gas and normal native failure do.
#[derive(Debug, Eq, PartialEq)]
pub struct PeriodConsensusSequence {
    period: rustaxa_types::FinalChainBlockNumber,
    next_sequence: u64,
}

impl PeriodConsensusSequence {
    /// Starts a zero-based sequence for `period`.
    #[must_use]
    pub const fn new(period: rustaxa_types::FinalChainBlockNumber) -> Self {
        Self {
            period,
            next_sequence: 0,
        }
    }

    /// Returns the pending period this sequence belongs to.
    #[must_use]
    pub const fn period(&self) -> rustaxa_types::FinalChainBlockNumber {
        self.period
    }

    /// Returns the sequence that the next reached consensus-native call receives.
    #[must_use]
    pub const fn next_sequence(&self) -> u64 {
        self.next_sequence
    }

    fn allocate(
        &mut self,
        period: rustaxa_types::FinalChainBlockNumber,
        transaction: rustaxa_types::FinalChainTransactionPosition,
    ) -> Result<NativeInvocationId, ExecutionDriverError> {
        if period != self.period {
            return Err(ExecutionDriverError::NativeSequencePeriod {
                expected: self.period,
                observed: period,
            });
        }
        let sequence = self.next_sequence;
        self.next_sequence = sequence
            .checked_add(1)
            .ok_or(ExecutionDriverError::NativeSequenceOverflow)?;
        Ok(NativeInvocationId {
            transaction,
            sequence,
        })
    }
}

#[derive(Debug)]
enum ParentInsertion {
    Root,
    Call {
        checkpoint: JournalCheckpoint,
        return_memory: std::ops::Range<usize>,
    },
    Create {
        checkpoint: JournalCheckpoint,
        attempted_address: [u8; 20],
    },
}

struct ActiveFrame {
    memory: crate::borrowed_memory::FrameMemory,
    interpreter: Interpreter<EthInterpreter>,
    insertion: ParentInsertion,
    full_value: num_bigint::BigUint,
    last_opcode: u8,
    trace_cost: u64,
}

fn low_word_bytes(value: &num_bigint::BigUint) -> [u8; 32] {
    let bytes = value.to_bytes_be();
    let low = &bytes[bytes.len().saturating_sub(32)..];
    let mut word = [0_u8; 32];
    word[32 - low.len()..].copy_from_slice(low);
    word
}

fn big_uint(value: U256) -> num_bigint::BigUint {
    num_bigint::BigUint::from_bytes_be(&value.to_be_bytes::<32>())
}

#[cfg(test)]
mod stateless_sequence_tests {
    use super::*;

    #[test]
    fn transaction_stateless_sequence_is_zero_based_monotonic_and_checked() {
        let transaction = rustaxa_types::FinalChainTransactionPosition::new(9);
        let mut sequence = TransactionStatelessSequence::default();
        assert_eq!(
            sequence.allocate(transaction).unwrap(),
            StatelessInvocationId {
                transaction,
                ordinal: 0,
            }
        );
        assert_eq!(
            sequence.allocate(transaction).unwrap(),
            StatelessInvocationId {
                transaction,
                ordinal: 1,
            }
        );
        sequence.next_ordinal = u64::MAX;
        assert_eq!(
            sequence.allocate(transaction),
            Err(ExecutionDriverError::StatelessOrdinalOverflow)
        );
        assert_eq!(sequence.next_ordinal, u64::MAX);
    }
}
