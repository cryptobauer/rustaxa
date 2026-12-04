//! Disposable default structured tracing over preceding committed state.
//!
//! The pinned Go `TraceRunner` executes prerequisite and target transactions in
//! one `BlockState` rooted at `max(execution_period - 1, 0)`. It does not commit
//! or reset that state between calls. This module preserves that lifecycle with
//! one dropped [`ExecutionJournal`]: dirty/original storage, refunds, logs,
//! transient values, account lifecycle and supplied nonces remain sequence local.
//! It returns only serialized structured results and the authenticated identity
//! used to start the sequence; it exposes no writes or publication authority.

use rustaxa_types::concrete_state::{
    ConcreteStateIdentity, ConcreteStateRead, execution::ConcreteExecutionRead,
};

use crate::{
    committed_reader::BorrowedCommitted,
    contracts::{
        BlockHashRead, CodeExecutionStatus, ExecutionBlockContext, ExecutionTransaction,
        ExecutionTransactionKind, NativePortError, TransactionExecutionResult,
    },
    driver::{
        ExecutionDriverError, NativeAddressClassifier, execute_top_level_call,
        execute_top_level_call_with_trace, execute_top_level_create,
        execute_top_level_create_with_trace,
    },
    envelope::EnvelopeRules,
    journal::ExecutionJournal,
    profile::{CorrectionStage, ExecutionProfile},
    structured_trace::{
        StructuredTraceResult, StructuredTraceSerializationError, serialize_results,
    },
    trace::{ExecutionTraceObserver, TraceEvent},
};

mod dashboard;
mod native_replay;

pub use dashboard::{DashboardReplay, run_dashboard_replay};

pub use native_replay::{
    HistoricalTraceFormat, run_structured_trace_with_native, run_trace_with_native,
};

/// Position of a transaction that aborted a disposable trace sequence.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TraceSequenceStage {
    /// Unobserved prerequisite transaction.
    Prefix,
    /// Target transaction with a fresh structured collector.
    Target,
}

/// Failure to establish, execute, or serialize a structured trace sequence.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StructuredTraceRunnerError {
    /// Historical wrapper has no corrected transaction-lifetime contract.
    /// Rejection occurs before reader access, admission, or native factory use.
    UnsupportedCorrectionStage(CorrectionStage),
    /// The supplied reader is not the exact preceding state selected by Go.
    /// No account, storage, code, or block-hash read has occurred.
    StatePeriodMismatch {
        /// Actual fixed reader identity, including its authenticated root.
        state: ConcreteStateIdentity,
        /// Required `max(execution_period - 1, 0)` state period.
        expected: rustaxa_types::FinalChainBlockNumber,
        /// Execution block period used to derive `expected`.
        execution: rustaxa_types::FinalChainBlockNumber,
    },
    /// Creating the private native port failed before sequence execution.
    NativeSession(NativePortError),
    /// One sequence transaction reached an infrastructure or unsupported path.
    Execution {
        /// Whether the transaction was a prerequisite or target.
        stage: TraceSequenceStage,
        /// Zero-based index within the corresponding input slice.
        index: usize,
        /// Exact existing driver error.
        error: ExecutionDriverError,
    },
    /// Observed facts could not form the qualified structured JSON shape.
    Serialization(StructuredTraceSerializationError),
    /// The reference tracer cannot produce a result without trace or vmTrace.
    InvalidOpenEthereumMode,
}

impl std::fmt::Display for StructuredTraceRunnerError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidOpenEthereumMode => formatter
                .write_str("runtime error: invalid memory address or nil pointer dereference"),
            _ => write!(formatter, "structured trace runner: {self:?}"),
        }
    }
}

impl std::error::Error for StructuredTraceRunnerError {}

/// Default structured-trace bytes bound to the committed state actually used.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StructuredTraceRun {
    /// Fixed preceding period/root from which the disposable sequence began.
    pub state: ConcreteStateIdentity,
    /// Exact JSON array returned by the bounded structured serializer.
    pub output: Vec<u8>,
}

#[derive(Default)]
struct StructuredEvents(Vec<TraceEvent>);

impl ExecutionTraceObserver for StructuredEvents {
    fn observe(&mut self, event: TraceEvent) {
        self.0.push(event);
    }
}

struct OwnedStructuredResult {
    gas_used: u64,
    failed: bool,
    return_value: Vec<u8>,
    events: Vec<TraceEvent>,
}

/// Runs one bounded default structured TraceRunner sequence.
///
/// `reader` must identify the committed state immediately preceding `block`,
/// except that execution period zero also selects state period zero. `prefix`
/// transactions execute first without observers. `targets` then execute in order
/// with one fresh collector apiece. Every transaction retains its supplied nonce;
/// this function does not apply the separate DryRunner nonce-replacement policy.
/// Consensus and code failures become ordinary JSON result rows for targets and
/// do not abort later targets. Prefix outcomes are intentionally discarded.
///
/// One journal is retained without [`ExecutionJournal::settle_transaction`]
/// across the whole sequence, matching Go's no-op `CommitTransaction` boundary.
/// The journal is always dropped before return, including on error. Direct
/// addresses selected by `native_addresses`, nested target calls, and trace fact
/// paths outside the reviewed driver boundary fail explicitly. This function
/// supports only the default structured mode; it does not route native calls,
/// implement OpenEthereum modes, open historical storage, or replay bytecode to
/// infer missing facts.
#[allow(
    clippy::too_many_arguments,
    reason = "Trace replay needs independent historical state, block context, and transaction inputs."
)]
pub fn run_structured_trace<
    R: ConcreteStateRead + ?Sized,
    B: BlockHashRead,
    N: NativeAddressClassifier,
>(
    reader: &R,
    block_hashes: &B,
    native_addresses: &N,
    block: &ExecutionBlockContext,
    prefix: &[ExecutionTransaction],
    targets: &[ExecutionTransaction],
    envelope_rules: EnvelopeRules,
    profile: ExecutionProfile,
) -> Result<StructuredTraceRun, StructuredTraceRunnerError> {
    let state = preceding_state(reader, block, profile)?;

    let mut journal = ExecutionJournal::new(BorrowedCommitted(reader));
    for (index, transaction) in prefix.iter().enumerate() {
        execute_untraced(
            &mut journal,
            block_hashes,
            native_addresses,
            block,
            transaction,
            envelope_rules,
            profile,
        )
        .map_err(|error| StructuredTraceRunnerError::Execution {
            stage: TraceSequenceStage::Prefix,
            index,
            error,
        })?;
    }

    let mut observed = Vec::with_capacity(targets.len());
    for (index, transaction) in targets.iter().enumerate() {
        let mut events = StructuredEvents::default();
        let execution = execute_traced(
            &mut journal,
            block_hashes,
            native_addresses,
            block,
            transaction,
            envelope_rules,
            profile,
            &mut events,
        )
        .map_err(|error| StructuredTraceRunnerError::Execution {
            stage: TraceSequenceStage::Target,
            index,
            error,
        })?;
        observed.push(owned_result(execution, events.0));
    }

    finish_structured(state, &observed)
}

fn finish_structured(
    state: ConcreteStateIdentity,
    observed: &[OwnedStructuredResult],
) -> Result<StructuredTraceRun, StructuredTraceRunnerError> {
    let supplied = observed.iter().map(|result| StructuredTraceResult {
        gas_used: result.gas_used,
        failed: result.failed,
        return_value: &result.return_value,
        events: &result.events,
    });
    let output = serialize_results(supplied).map_err(StructuredTraceRunnerError::Serialization)?;
    Ok(StructuredTraceRun { state, output })
}

fn preceding_state(
    reader: &(impl ConcreteStateRead + ?Sized),
    block: &ExecutionBlockContext,
    profile: ExecutionProfile,
) -> Result<ConcreteStateIdentity, StructuredTraceRunnerError> {
    if profile.correction_stage() != CorrectionStage::Historical {
        return Err(StructuredTraceRunnerError::UnsupportedCorrectionStage(
            profile.correction_stage(),
        ));
    }
    let state = reader.identity();
    let expected =
        rustaxa_types::FinalChainBlockNumber::new(block.period.as_u64().saturating_sub(1));
    if state.period != expected {
        return Err(StructuredTraceRunnerError::StatePeriodMismatch {
            state,
            expected,
            execution: block.period,
        });
    }
    Ok(state)
}

#[allow(
    clippy::too_many_arguments,
    reason = "Replay shares the frame inputs with traced execution."
)]
fn execute_untraced<R: ConcreteExecutionRead, B: BlockHashRead, N: NativeAddressClassifier>(
    journal: &mut ExecutionJournal<R>,
    block_hashes: &B,
    native_addresses: &N,
    block: &ExecutionBlockContext,
    transaction: &ExecutionTransaction,
    envelope_rules: EnvelopeRules,
    profile: ExecutionProfile,
) -> Result<TransactionExecutionResult, ExecutionDriverError> {
    match transaction.kind {
        ExecutionTransactionKind::Call => execute_top_level_call(
            journal,
            block_hashes,
            native_addresses,
            block,
            transaction,
            envelope_rules,
            profile,
        ),
        ExecutionTransactionKind::Create => execute_top_level_create(
            journal,
            block_hashes,
            native_addresses,
            block,
            transaction,
            envelope_rules,
            profile,
        ),
        kind => Err(ExecutionDriverError::UnsupportedTransactionKind(kind)),
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "Tracing adds an observer to the normal frame inputs."
)]
fn execute_traced<R: ConcreteExecutionRead, B: BlockHashRead, N: NativeAddressClassifier>(
    journal: &mut ExecutionJournal<R>,
    block_hashes: &B,
    native_addresses: &N,
    block: &ExecutionBlockContext,
    transaction: &ExecutionTransaction,
    envelope_rules: EnvelopeRules,
    profile: ExecutionProfile,
    observer: &mut dyn ExecutionTraceObserver,
) -> Result<TransactionExecutionResult, ExecutionDriverError> {
    match transaction.kind {
        ExecutionTransactionKind::Call => execute_top_level_call_with_trace(
            journal,
            block_hashes,
            native_addresses,
            block,
            transaction,
            envelope_rules,
            profile,
            observer,
        ),
        ExecutionTransactionKind::Create => execute_top_level_create_with_trace(
            journal,
            block_hashes,
            native_addresses,
            block,
            transaction,
            envelope_rules,
            profile,
            observer,
        ),
        kind => Err(ExecutionDriverError::UnsupportedTransactionKind(kind)),
    }
}

fn owned_result(
    execution: TransactionExecutionResult,
    events: Vec<TraceEvent>,
) -> OwnedStructuredResult {
    let (gas_used, failed, return_value) = match execution {
        TransactionExecutionResult::Executed(result) => (
            result.gas_used.as_u64(),
            !matches!(result.status, CodeExecutionStatus::Success),
            result.output,
        ),
        TransactionExecutionResult::ConsensusFailure(result) => {
            (result.gas_used.as_u64(), true, result.output)
        }
    };
    OwnedStructuredResult {
        gas_used,
        failed,
        return_value,
        events,
    }
}
