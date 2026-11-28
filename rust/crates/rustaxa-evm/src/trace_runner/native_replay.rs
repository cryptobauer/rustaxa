//! Disposable replay with native dispatch and the selected RPC trace format.

use rustaxa_types::concrete_state::{ConcreteStateIdentity, ConcreteStateRead};

use super::{
    StructuredTraceRun, StructuredTraceRunnerError, TraceSequenceStage, execute_traced,
    owned_result,
};
use crate::{
    committed_reader::BorrowedCommitted,
    contracts::{
        BlockHashRead, ExecutionBlockContext, ExecutionTransaction, ExecutionTransactionKind,
        NativeExecutionPort, NativePortError, TransactionExecutionResult,
    },
    driver::{
        ExecutionDriverError, NativeAddressClassifier, NativeExecution, PeriodConsensusSequence,
        execute_admitted_call, execute_admitted_create, execute_top_level_call_with_native,
        execute_top_level_create_with_native,
    },
    envelope::{EnvelopeAdmission, EnvelopeRules, IntrinsicGasSchedule, admit},
    journal::ExecutionJournal,
    openethereum_trace::OpenEthereumTrace,
    profile::{CorrectionStage, TaraxaProfile},
    structured_trace::{StructuredTraceResult, serialize_structured_results},
    trace::{ExecutionTraceObserver, TraceCollector},
};

/// Runs a disposable default structured sequence with direct native CALL targets.
///
/// State selection, supplied nonces, retained journal and normal failure rows
/// follow [`super::run_structured_trace`]. One private native port and period sequence
/// span all prefix/target calls and are dropped with the journal on every exit.
/// No write set, rewards plan or publication capability escapes.
///
/// Before any state read, `native_factory` receives the authenticated preceding
/// concrete identity and execution period. It must bind its semantic snapshot
/// and configuration to both. Go's TraceRunner native reader factory returns
/// live sequence state even for delayed queries; the adapter must establish that
/// policy for each admitted method. A normal historical simulation port is not
/// a substitute. The initial real-port evidence covers current metadata updates
/// and `getValidator`, not all delayed methods or period-zero native sessions.
///
/// Prefix CALL/CREATE uses the existing native driver. Direct addresses selected
/// by either classifier use the native CALL driver for targets, preserving its
/// integrity/unsupported checks. These calls have no interpreter opcode rows in
/// Go. Other targets use the existing bounded traced driver; unsupported nested
/// target paths fail without returning partial JSON. Native/ordinary code and
/// consensus failures remain result rows and do not abort later targets.
/// Factory errors use [`StructuredTraceRunnerError::NativeSession`]; driver errors
/// retain the failing stage/index. OpenEthereum and RPC routing remain separate.
#[allow(clippy::too_many_arguments)]
pub fn run_structured_trace_with_native<
    R: ConcreteStateRead + ?Sized,
    B: BlockHashRead,
    A: NativeAddressClassifier,
    C: NativeAddressClassifier,
    P: NativeExecutionPort,
    F: FnOnce(
        ConcreteStateIdentity,
        rustaxa_types::FinalChainBlockNumber,
    ) -> Result<P, NativePortError>,
>(
    reader: &R,
    block_hashes: &B,
    all_native_addresses: &A,
    consensus_native_addresses: &C,
    native_factory: F,
    block: &ExecutionBlockContext,
    prefix: &[ExecutionTransaction],
    targets: &[ExecutionTransaction],
    envelope_rules: EnvelopeRules,
    profile: TaraxaProfile,
) -> Result<StructuredTraceRun, StructuredTraceRunnerError> {
    run_trace_with_native(
        reader,
        block_hashes,
        all_native_addresses,
        consensus_native_addresses,
        native_factory,
        block,
        prefix,
        targets,
        envelope_rules,
        profile,
        HistoricalTraceFormat::Debug,
    )
}

/// Select the historical RPC output format for one private replay sequence.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HistoricalTraceFormat {
    /// Structured trace for the Debug RPCs.
    Debug,
    /// Flat call trace, with optional VM operations.
    OpenEthereum {
        /// Include the call tree.
        trace: bool,
        /// Include VM operations and the call tree.
        vm_trace: bool,
    },
}

/// Replay prerequisites and targets on the committed parent in one private journal.
///
/// Each target has a separate collector. Replay returns an ordered JSON result
/// array and discards the journal. An unavailable checkpoint or execution
/// dependency fails the request without returning partial results.
#[allow(clippy::too_many_arguments)]
pub fn run_trace_with_native<
    R: ConcreteStateRead + ?Sized,
    B: BlockHashRead,
    A: NativeAddressClassifier,
    C: NativeAddressClassifier,
    P: NativeExecutionPort,
    F: FnOnce(
        ConcreteStateIdentity,
        rustaxa_types::FinalChainBlockNumber,
    ) -> Result<P, NativePortError>,
>(
    reader: &R,
    block_hashes: &B,
    all_native_addresses: &A,
    consensus_native_addresses: &C,
    native_factory: F,
    block: &ExecutionBlockContext,
    prefix: &[ExecutionTransaction],
    targets: &[ExecutionTransaction],
    envelope_rules: EnvelopeRules,
    profile: TaraxaProfile,
    format: HistoricalTraceFormat,
) -> Result<StructuredTraceRun, StructuredTraceRunnerError> {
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
    let mut port =
        native_factory(state, block.period).map_err(StructuredTraceRunnerError::NativeSession)?;
    let mut sequence = PeriodConsensusSequence::new(block.period);
    let mut journal = ExecutionJournal::new(BorrowedCommitted(reader));
    for (index, transaction) in prefix.iter().enumerate() {
        let result = match transaction.kind {
            ExecutionTransactionKind::Call => execute_top_level_call_with_native(
                &mut journal,
                block_hashes,
                all_native_addresses,
                consensus_native_addresses,
                &mut port,
                &mut sequence,
                block,
                transaction,
                envelope_rules,
                profile,
            ),
            ExecutionTransactionKind::Create => execute_top_level_create_with_native(
                &mut journal,
                block_hashes,
                all_native_addresses,
                consensus_native_addresses,
                &mut port,
                &mut sequence,
                block,
                transaction,
                envelope_rules,
                profile,
            ),
            kind => Err(ExecutionDriverError::UnsupportedTransactionKind(kind)),
        };
        result.map_err(|error| StructuredTraceRunnerError::Execution {
            stage: TraceSequenceStage::Prefix,
            index,
            error,
        })?;
    }
    let mut observed = Vec::new();
    let mut openethereum = Vec::new();
    for (index, transaction) in targets.iter().enumerate() {
        let mut collector = TraceCollector::default();
        let mut openethereum_trace = match format {
            HistoricalTraceFormat::Debug => None,
            HistoricalTraceFormat::OpenEthereum {
                trace: false,
                vm_trace: false,
            } => {
                return Err(StructuredTraceRunnerError::InvalidOpenEthereumMode);
            }
            HistoricalTraceFormat::OpenEthereum { vm_trace, .. } => {
                Some(OpenEthereumTrace::new(vm_trace))
            }
        };
        let with_frames = openethereum_trace.is_some();
        let observer: &mut dyn ExecutionTraceObserver = match openethereum_trace.as_mut() {
            Some(trace) => trace,
            None => &mut collector,
        };
        let execution = if transaction.kind == ExecutionTransactionKind::Call
            || (transaction.kind == ExecutionTransactionKind::Create && with_frames)
        {
            crate::driver::validate_profile(&journal, profile).map_err(|error| {
                StructuredTraceRunnerError::Execution {
                    stage: TraceSequenceStage::Target,
                    index,
                    error,
                }
            })?;
            match admit(
                &mut journal,
                transaction,
                envelope_rules,
                IntrinsicGasSchedule::PINNED,
            ) {
                Ok(EnvelopeAdmission::Rejected(result)) => {
                    Ok(TransactionExecutionResult::ConsensusFailure(result))
                }
                Ok(EnvelopeAdmission::Admitted(admitted)) => {
                    let execute = if transaction.kind == ExecutionTransactionKind::Call {
                        execute_admitted_call
                    } else {
                        execute_admitted_create
                    };
                    execute(
                        &mut journal,
                        block_hashes,
                        all_native_addresses,
                        block,
                        transaction,
                        &admitted,
                        profile,
                        Some(NativeExecution::new(
                            consensus_native_addresses,
                            &mut port,
                            &mut sequence,
                        )),
                        Some(observer),
                    )
                }
                Err(error) => Err(error.into()),
            }
        } else {
            execute_traced(
                &mut journal,
                block_hashes,
                all_native_addresses,
                block,
                transaction,
                envelope_rules,
                profile,
                observer,
            )
        }
        .map_err(|error| StructuredTraceRunnerError::Execution {
            stage: TraceSequenceStage::Target,
            index,
            error,
        })?;
        if let Some(trace) = openethereum_trace {
            let output = match execution {
                TransactionExecutionResult::Executed(result) => result.output,
                TransactionExecutionResult::ConsensusFailure(result) => result.output,
            };
            openethereum.push(trace.finish(&output));
        } else {
            observed.push(owned_result(execution, collector));
        }
    }
    if matches!(format, HistoricalTraceFormat::OpenEthereum { .. }) {
        return Ok(StructuredTraceRun {
            state,
            output: serde_json::to_vec(&openethereum).expect("trace contains only JSON values"),
        });
    }
    let supplied = observed
        .iter()
        .map(|result| StructuredTraceResult {
            gas_used: result.gas_used,
            failed: result.failed,
            return_value: &result.return_value,
            events: &result.events,
        })
        .collect::<Vec<_>>();
    let output = serialize_structured_results(&supplied)
        .map_err(StructuredTraceRunnerError::Serialization)?;
    Ok(StructuredTraceRun { state, output })
}
