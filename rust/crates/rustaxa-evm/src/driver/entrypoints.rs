//! Top-level transaction admission and dispatch to CALL or CREATE.

use super::root_frame::{execute_admitted_call, execute_admitted_create};
use super::{
    ExecutionDriverError, NativeAddressClassifier, NativeExecution, PeriodConsensusSequence,
    TransactionStatelessSequence, validate_native_period, validate_profile,
};
use crate::contracts::{
    BlockHashRead, ExecutionBlockContext, ExecutionTransaction, ExecutionTransactionKind,
    NativeExecutionPort, TransactionExecutionResult,
};
use crate::envelope::{EnvelopeAdmission, EnvelopeRules, IntrinsicGasSchedule, admit};
use crate::journal::ExecutionJournal;
use crate::profile::TaraxaProfile;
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
    profile: TaraxaProfile,
) -> Result<TransactionExecutionResult, ExecutionDriverError> {
    validate_profile(journal, profile)?;
    if transaction.kind != ExecutionTransactionKind::Call || transaction.receiver.is_none() {
        return Err(ExecutionDriverError::UnsupportedTransactionKind(
            transaction.kind,
        ));
    }
    let admission = admit(
        journal,
        transaction,
        envelope_rules,
        IntrinsicGasSchedule::PINNED,
    )?;
    let EnvelopeAdmission::Admitted(admitted) = admission else {
        let EnvelopeAdmission::Rejected(result) = admission else {
            unreachable!()
        };
        return Ok(TransactionExecutionResult::ConsensusFailure(result));
    };
    execute_admitted_call(
        journal,
        block_hashes,
        native_addresses,
        block,
        transaction,
        &admitted,
        profile,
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
#[allow(clippy::too_many_arguments)]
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
    profile: TaraxaProfile,
    observer: &mut dyn ExecutionTraceObserver,
) -> Result<TransactionExecutionResult, ExecutionDriverError> {
    validate_profile(journal, profile)?;
    if transaction.kind != ExecutionTransactionKind::Call || transaction.receiver.is_none() {
        return Err(ExecutionDriverError::UnsupportedTransactionKind(
            transaction.kind,
        ));
    }
    let admission = admit(
        journal,
        transaction,
        envelope_rules,
        IntrinsicGasSchedule::PINNED,
    )?;
    let EnvelopeAdmission::Admitted(admitted) = admission else {
        let EnvelopeAdmission::Rejected(result) = admission else {
            unreachable!()
        };
        return Ok(TransactionExecutionResult::ConsensusFailure(result));
    };
    execute_admitted_call(
        journal,
        block_hashes,
        native_addresses,
        block,
        transaction,
        &admitted,
        profile,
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
#[allow(clippy::too_many_arguments)]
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
    profile: TaraxaProfile,
) -> Result<TransactionExecutionResult, ExecutionDriverError> {
    validate_profile(journal, profile)?;
    crate::native::validate_native_stage(journal, native_port)?;
    validate_native_period(native_sequence, block.period)?;
    if transaction.kind != ExecutionTransactionKind::Call || transaction.receiver.is_none() {
        return Err(ExecutionDriverError::UnsupportedTransactionKind(
            transaction.kind,
        ));
    }
    execute_top_level_message_with_native(
        journal,
        block_hashes,
        all_native_addresses,
        consensus_native_addresses,
        native_port,
        native_sequence,
        block,
        transaction,
        envelope_rules,
        profile,
    )
}

/// Executes an application-planned System CALL with ordinary envelope economics.
///
/// The caller supplies exact bytes from its authenticated system plan. Shape,
/// fixed sender, zero price/value, gas limit and decoded facts are checked before
/// journal access. This entry grants no authority to select a bridge or method.
#[allow(clippy::too_many_arguments)]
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
    profile: TaraxaProfile,
    authorized_rlp: &[u8],
) -> Result<TransactionExecutionResult, ExecutionDriverError> {
    validate_profile(journal, profile)?;
    crate::native::validate_native_stage(journal, native_port)?;
    validate_native_period(native_sequence, block.period)?;
    crate::input::validate_system_call_input(transaction, block.gas_limit, authorized_rlp)
        .map_err(|error| ExecutionDriverError::InvalidSystemTransaction(format!("{error:#}")))?;
    execute_top_level_message_with_native(
        journal,
        block_hashes,
        all_native_addresses,
        consensus_native_addresses,
        native_port,
        native_sequence,
        block,
        transaction,
        envelope_rules,
        profile,
    )
}

#[allow(clippy::too_many_arguments)]
fn execute_top_level_message_with_native<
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
    profile: TaraxaProfile,
) -> Result<TransactionExecutionResult, ExecutionDriverError> {
    let admission = admit(
        journal,
        transaction,
        envelope_rules,
        IntrinsicGasSchedule::PINNED,
    )?;
    let EnvelopeAdmission::Admitted(admitted) = admission else {
        let EnvelopeAdmission::Rejected(result) = admission else {
            unreachable!()
        };
        return Ok(TransactionExecutionResult::ConsensusFailure(result));
    };
    execute_admitted_call(
        journal,
        block_hashes,
        all_native_addresses,
        block,
        transaction,
        &admitted,
        profile,
        Some(NativeExecution {
            consensus_addresses: consensus_native_addresses,
            port: native_port,
            sequence: native_sequence,
            stateless_sequence: TransactionStatelessSequence::default(),
        }),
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
    profile: TaraxaProfile,
) -> Result<TransactionExecutionResult, ExecutionDriverError> {
    validate_profile(journal, profile)?;
    if transaction.kind != ExecutionTransactionKind::Create || transaction.receiver.is_some() {
        return Err(ExecutionDriverError::UnsupportedTransactionKind(
            transaction.kind,
        ));
    }
    let admission = admit(
        journal,
        transaction,
        envelope_rules,
        IntrinsicGasSchedule::PINNED,
    )?;
    let EnvelopeAdmission::Admitted(admitted) = admission else {
        let EnvelopeAdmission::Rejected(result) = admission else {
            unreachable!()
        };
        return Ok(TransactionExecutionResult::ConsensusFailure(result));
    };
    execute_admitted_create(
        journal,
        block_hashes,
        native_addresses,
        block,
        transaction,
        &admitted,
        profile,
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
#[allow(clippy::too_many_arguments)]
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
    profile: TaraxaProfile,
    observer: &mut dyn ExecutionTraceObserver,
) -> Result<TransactionExecutionResult, ExecutionDriverError> {
    validate_profile(journal, profile)?;
    if transaction.kind != ExecutionTransactionKind::Create || transaction.receiver.is_some() {
        return Err(ExecutionDriverError::UnsupportedTransactionKind(
            transaction.kind,
        ));
    }
    let admission = admit(
        journal,
        transaction,
        envelope_rules,
        IntrinsicGasSchedule::PINNED,
    )?;
    let EnvelopeAdmission::Admitted(admitted) = admission else {
        let EnvelopeAdmission::Rejected(result) = admission else {
            unreachable!()
        };
        return Ok(TransactionExecutionResult::ConsensusFailure(result));
    };
    execute_admitted_create(
        journal,
        block_hashes,
        native_addresses,
        block,
        transaction,
        &admitted,
        profile,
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
#[allow(clippy::too_many_arguments)]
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
    profile: TaraxaProfile,
) -> Result<TransactionExecutionResult, ExecutionDriverError> {
    validate_profile(journal, profile)?;
    crate::native::validate_native_stage(journal, native_port)?;
    validate_native_period(native_sequence, block.period)?;
    if transaction.kind != ExecutionTransactionKind::Create || transaction.receiver.is_some() {
        return Err(ExecutionDriverError::UnsupportedTransactionKind(
            transaction.kind,
        ));
    }
    let admission = admit(
        journal,
        transaction,
        envelope_rules,
        IntrinsicGasSchedule::PINNED,
    )?;
    let EnvelopeAdmission::Admitted(admitted) = admission else {
        let EnvelopeAdmission::Rejected(result) = admission else {
            unreachable!()
        };
        return Ok(TransactionExecutionResult::ConsensusFailure(result));
    };
    execute_admitted_create(
        journal,
        block_hashes,
        all_native_addresses,
        block,
        transaction,
        &admitted,
        profile,
        Some(NativeExecution {
            consensus_addresses: consensus_native_addresses,
            port: native_port,
            sequence: native_sequence,
            stateless_sequence: TransactionStatelessSequence::default(),
        }),
        None,
    )
}
