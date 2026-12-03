//! Top-level transaction admission and dispatch to CALL or CREATE.

use super::root_frame::{execute_admitted_call, execute_admitted_create};
use super::{
    ExecutionDriverError, NativeAddressClassifier, NativeExecution, PeriodConsensusSequence,
    validate_native_period, validate_profile,
};
use crate::contracts::{
    BlockHashRead, ExecutionBlockContext, ExecutionTransaction, ExecutionTransactionKind,
    NativeExecutionPort, TransactionExecutionResult,
};
use crate::envelope::{EnvelopeAdmission, EnvelopeRules, IntrinsicGasSchedule, admit};
use crate::journal::ExecutionJournal;
use crate::profile::ExecutionProfile;
use crate::trace::ExecutionTraceObserver;
use rustaxa_types::concrete_state::execution::ConcreteExecutionRead;

/// Executes and settles one ordinary top-level CALL.
///
/// Consensus rejections and bytecode failures are returned as transaction
/// results. Infrastructure/unsupported errors abort the pending period; the
/// caller must discard the journal because envelope admission may already have
/// changed its sender balance or nonce.
pub fn execute_top_level_call<
    R: ConcreteExecutionRead,
    B: BlockHashRead,
    N: NativeAddressClassifier,
>(
    journal: &mut ExecutionJournal<R>,
    block_hashes: &B,
    native_addresses: &N,
    block: &ExecutionBlockContext,
    transaction: &ExecutionTransaction,
    envelope_rules: EnvelopeRules,
    profile: ExecutionProfile,
) -> Result<TransactionExecutionResult, ExecutionDriverError> {
    execute_root(
        journal,
        block_hashes,
        native_addresses,
        block,
        transaction,
        envelope_rules,
        profile,
        RootKind::Call,
        None,
        None,
    )
}

/// Executes and settles one ordinary top-level CALL while collecting exact trace facts.
///
/// The observer sees facts from the same interpreter invocation used for the
/// returned execution result. This bounded entry point emits opcode rows only
/// and supports admitted ordinary opcodes plus the reviewed REVERT and
/// RETURNDATACOPY fault paths.
/// It returns [`ExecutionDriverError::TraceFactUnavailable`] before fabricating
/// facts for gas-admission failures or nested CALL/CREATE opcodes whose reference
/// cost boundary is not yet witnessed. The caller must discard the journal and
/// collector after such an error.
#[allow(
    clippy::too_many_arguments,
    reason = "Keep the call inputs and trace observer explicit at the execution boundary."
)]
pub fn execute_top_level_call_with_trace<
    R: ConcreteExecutionRead,
    B: BlockHashRead,
    N: NativeAddressClassifier,
>(
    journal: &mut ExecutionJournal<R>,
    block_hashes: &B,
    native_addresses: &N,
    block: &ExecutionBlockContext,
    transaction: &ExecutionTransaction,
    envelope_rules: EnvelopeRules,
    profile: ExecutionProfile,
    observer: &mut dyn ExecutionTraceObserver,
) -> Result<TransactionExecutionResult, ExecutionDriverError> {
    execute_root(
        journal,
        block_hashes,
        native_addresses,
        block,
        transaction,
        envelope_rules,
        profile,
        RootKind::Call,
        None,
        Some(observer),
    )
}

/// Executes CALL with an explicit consensus port and reviewed stateless helpers.
///
/// `all_native_addresses` is the complete native/precompile set for the period;
/// `consensus_native_addresses` is the subset owned by `native_port`. An address
/// selected only by the complete set uses a reviewed stateless helper at exact
/// addresses 1–9 and profile-selected BLS, P-256 and Falcon; other such addresses
/// remain unavailable. The full classifier owns historical activation, including
/// whether Ficus enables address 9. Overlap
/// between consensus and reviewed stateless addresses is an integrity error.
/// The caller owns one [`PeriodConsensusSequence`] for the pending period and must
/// discard the journal, port and sequence together after any returned error.
#[allow(
    clippy::too_many_arguments,
    reason = "Keep the call inputs and native dispatch ports explicit at the execution boundary."
)]
pub fn execute_top_level_call_with_native<
    R: ConcreteExecutionRead,
    B: BlockHashRead,
    A: NativeAddressClassifier,
    C: NativeAddressClassifier,
    P: NativeExecutionPort,
>(
    journal: &mut ExecutionJournal<R>,
    block_hashes: &B,
    all_native_addresses: &A,
    consensus_native_addresses: &C,
    native_port: &mut P,
    native_sequence: &mut PeriodConsensusSequence,
    block: &ExecutionBlockContext,
    transaction: &ExecutionTransaction,
    envelope_rules: EnvelopeRules,
    profile: ExecutionProfile,
) -> Result<TransactionExecutionResult, ExecutionDriverError> {
    execute_root(
        journal,
        block_hashes,
        all_native_addresses,
        block,
        transaction,
        envelope_rules,
        profile,
        RootKind::Call,
        Some(NativeExecution::new(
            consensus_native_addresses,
            native_port,
            native_sequence,
        )),
        None,
    )
}

/// Executes an application-planned System CALL with ordinary envelope economics.
///
/// The caller supplies exact bytes from its authenticated system plan. Shape,
/// fixed sender, zero price/value, gas limit and decoded facts are checked before
/// journal access. This entry grants no authority to select a bridge or method.
#[allow(
    clippy::too_many_arguments,
    reason = "System calls require independent state, native dispatch, block, and message inputs."
)]
pub fn execute_top_level_system_call_with_native<
    R: ConcreteExecutionRead,
    B: BlockHashRead,
    A: NativeAddressClassifier,
    C: NativeAddressClassifier,
    P: NativeExecutionPort,
>(
    journal: &mut ExecutionJournal<R>,
    block_hashes: &B,
    all_native_addresses: &A,
    consensus_native_addresses: &C,
    native_port: &mut P,
    native_sequence: &mut PeriodConsensusSequence,
    block: &ExecutionBlockContext,
    transaction: &ExecutionTransaction,
    envelope_rules: EnvelopeRules,
    profile: ExecutionProfile,
    authorized_rlp: &[u8],
) -> Result<TransactionExecutionResult, ExecutionDriverError> {
    execute_root(
        journal,
        block_hashes,
        all_native_addresses,
        block,
        transaction,
        envelope_rules,
        profile,
        RootKind::System(authorized_rlp),
        Some(NativeExecution::new(
            consensus_native_addresses,
            native_port,
            native_sequence,
        )),
        None,
    )
}

/// Executes and settles one top-level CREATE using the exact transaction nonce.
///
/// Creator nonce increments survive collision and child failure, while the
/// child checkpoint owns target account, transfer, initcode storage/logs and
/// runtime code. Infrastructure/unsupported errors abort the pending period;
/// callers must discard the possibly admission-mutated journal.
pub fn execute_top_level_create<
    R: ConcreteExecutionRead,
    B: BlockHashRead,
    N: NativeAddressClassifier,
>(
    journal: &mut ExecutionJournal<R>,
    block_hashes: &B,
    native_addresses: &N,
    block: &ExecutionBlockContext,
    transaction: &ExecutionTransaction,
    envelope_rules: EnvelopeRules,
    profile: ExecutionProfile,
) -> Result<TransactionExecutionResult, ExecutionDriverError> {
    execute_root(
        journal,
        block_hashes,
        native_addresses,
        block,
        transaction,
        envelope_rules,
        profile,
        RootKind::Create,
        None,
        None,
    )
}

/// Executes and settles one ordinary top-level CREATE while collecting trace facts.
///
/// This observes the existing initcode interpreter and retains its one-based
/// depth and exact opcode rows. Nested CALL/CREATE opcode tracing and
/// gas-admission failures remain explicit unsupported trace facts under the same
/// discard requirement as [`execute_top_level_call_with_trace`].
#[allow(
    clippy::too_many_arguments,
    reason = "Keep the creation inputs and trace observer explicit at the execution boundary."
)]
pub fn execute_top_level_create_with_trace<
    R: ConcreteExecutionRead,
    B: BlockHashRead,
    N: NativeAddressClassifier,
>(
    journal: &mut ExecutionJournal<R>,
    block_hashes: &B,
    native_addresses: &N,
    block: &ExecutionBlockContext,
    transaction: &ExecutionTransaction,
    envelope_rules: EnvelopeRules,
    profile: ExecutionProfile,
    observer: &mut dyn ExecutionTraceObserver,
) -> Result<TransactionExecutionResult, ExecutionDriverError> {
    execute_root(
        journal,
        block_hashes,
        native_addresses,
        block,
        transaction,
        envelope_rules,
        profile,
        RootKind::Create,
        None,
        Some(observer),
    )
}

/// Executes CREATE initcode with consensus and reviewed stateless call handling.
///
/// The classifiers and period-local sequence have the same invariants as
/// [`execute_top_level_call_with_native`]. CREATE itself is ordinary; this port
/// and reviewed helpers at addresses 1–9 are available to CALL-family actions
/// yielded by its initcode descendants.
#[allow(
    clippy::too_many_arguments,
    reason = "Keep the creation inputs and native dispatch ports explicit at the execution boundary."
)]
pub fn execute_top_level_create_with_native<
    R: ConcreteExecutionRead,
    B: BlockHashRead,
    A: NativeAddressClassifier,
    C: NativeAddressClassifier,
    P: NativeExecutionPort,
>(
    journal: &mut ExecutionJournal<R>,
    block_hashes: &B,
    all_native_addresses: &A,
    consensus_native_addresses: &C,
    native_port: &mut P,
    native_sequence: &mut PeriodConsensusSequence,
    block: &ExecutionBlockContext,
    transaction: &ExecutionTransaction,
    envelope_rules: EnvelopeRules,
    profile: ExecutionProfile,
) -> Result<TransactionExecutionResult, ExecutionDriverError> {
    execute_root(
        journal,
        block_hashes,
        all_native_addresses,
        block,
        transaction,
        envelope_rules,
        profile,
        RootKind::Create,
        Some(NativeExecution::new(
            consensus_native_addresses,
            native_port,
            native_sequence,
        )),
        None,
    )
}

enum RootKind<'a> {
    Call,
    Create,
    System(&'a [u8]),
}

#[allow(
    clippy::too_many_arguments,
    reason = "The root frame uses the execution state, block context, and independent execution ports."
)]
fn execute_root<R: ConcreteExecutionRead, B: BlockHashRead, N: NativeAddressClassifier>(
    journal: &mut ExecutionJournal<R>,
    block_hashes: &B,
    native_addresses: &N,
    block: &ExecutionBlockContext,
    transaction: &ExecutionTransaction,
    envelope_rules: EnvelopeRules,
    profile: ExecutionProfile,
    kind: RootKind<'_>,
    native: Option<NativeExecution<'_>>,
    observer: Option<&mut dyn ExecutionTraceObserver>,
) -> Result<TransactionExecutionResult, ExecutionDriverError> {
    validate_profile(journal, profile)?;
    if let Some(native) = &native {
        crate::native::validate_native_stage(journal, native.port)?;
        validate_native_period(native.sequence, block.period)?;
    }
    let execute = match kind {
        RootKind::Call
            if transaction.kind == ExecutionTransactionKind::Call
                && transaction.receiver.is_some() =>
        {
            execute_admitted_call
        }
        RootKind::Create
            if transaction.kind == ExecutionTransactionKind::Create
                && transaction.receiver.is_none() =>
        {
            execute_admitted_create
        }
        RootKind::System(authorized_rlp) => {
            crate::input::validate_system_call_input(transaction, block.gas_limit, authorized_rlp)
                .map_err(|error| {
                    ExecutionDriverError::InvalidSystemTransaction(format!("{error:#}"))
                })?;
            execute_admitted_call
        }
        RootKind::Call | RootKind::Create => {
            return Err(ExecutionDriverError::UnsupportedTransactionKind(
                transaction.kind,
            ));
        }
    };
    match admit(
        journal,
        transaction,
        envelope_rules,
        IntrinsicGasSchedule::PINNED,
    )? {
        EnvelopeAdmission::Rejected(result) => {
            Ok(TransactionExecutionResult::ConsensusFailure(result))
        }
        EnvelopeAdmission::Admitted(admitted) => execute(
            journal,
            block_hashes,
            native_addresses,
            block,
            transaction,
            &admitted,
            profile,
            native,
            observer,
        ),
    }
}
