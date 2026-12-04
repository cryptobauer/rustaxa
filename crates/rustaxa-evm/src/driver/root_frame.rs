//! Root CALL and CREATE execution and settlement after envelope admission.

use super::frame_result::map_terminal;
use super::frame_trace::{
    frame_bytes, observe_frame_enter, observe_root_call, observe_settled_root, omit_frame,
};
use super::interpreter::run_revm;
use super::stateless_dispatch::invoke_stateless;
use super::{
    ExecutionDriverError, NativeAddressClassifier, NativeExecution, NativeRoute, classify_native,
    native_frame_status,
};
use crate::contracts::{
    BlockHashRead, CodeExecutionError, CodeExecutionStatus, ExecutionBlockContext,
    ExecutionTransaction, NativeCallKind, NativeInvocation, StatelessInvocation,
    TransactionExecutionResult,
};
use crate::envelope::{AdmittedTransaction, FrameSettlement, FrameSettlementStatus, settle};
use crate::frame::{CreateScheme, create_address, settle_code_deposit};
use crate::journal::{ExecutionJournal, JournalCheckpoint, JournalError};
use crate::native::invoke_native;
use crate::profile::ExecutionProfile;
use crate::trace::{ExecutionTraceObserver, TraceFrameEnter, TraceFrameKind};
use num_bigint::BigInt;
use rustaxa_types::FinalChainGas;
use rustaxa_types::concrete_state::execution::ConcreteExecutionRead;

/// Executes initcode and settles one admitted top-level CREATE.
///
/// The caller supplies admitted gas, the selected rules and the pending journal.
/// Code failures return a settled transaction result. A driver error requires
/// the caller to discard the pending journal.
#[allow(
    clippy::too_many_arguments,
    reason = "The admitted creation uses separate state, block, trace, and native execution inputs."
)]
pub(crate) fn execute_admitted_create<
    R: ConcreteExecutionRead,
    B: BlockHashRead,
    N: NativeAddressClassifier,
>(
    journal: &mut ExecutionJournal<R>,
    block_hashes: &B,
    native_addresses: &N,
    block: &ExecutionBlockContext,
    transaction: &ExecutionTransaction,
    admitted: &AdmittedTransaction,
    profile: ExecutionProfile,
    mut native: Option<NativeExecution<'_>>,
    mut observer: Option<&mut dyn ExecutionTraceObserver>,
) -> Result<TransactionExecutionResult, ExecutionDriverError> {
    crate::journal::duration_journal_read_role(true, 5, transaction.sender);
    crate::journal::duration_journal_read_role(false, 5, transaction.sender);
    let attempted = create_address(
        transaction.sender,
        &CreateScheme::Create {
            nonce: transaction.nonce.clone(),
        },
        &transaction.input,
    );
    let sender = journal.account(transaction.sender)?;
    if transaction.sender != [0_u8; 20]
        && sender.balance.value() < &BigInt::from(transaction.value.value().clone())
    {
        omit_frame(&mut observer);
        return settle(
            journal,
            transaction,
            admitted,
            FrameSettlement {
                status: FrameSettlementStatus::InsufficientBalanceForTransfer,
                gas_left: admitted.action_gas,
                output: Vec::new(),
                attempted_contract_address: Some(attempted),
            },
        )
        .map_err(Into::into);
    }

    journal.set_nonce(transaction.sender, transaction.nonce.next())?;
    let target = journal.account_metadata(attempted)?;
    if !target.nonce.is_zero() || target.code_size != 0 {
        omit_frame(&mut observer);
        return settle(
            journal,
            transaction,
            admitted,
            FrameSettlement {
                status: FrameSettlementStatus::CodeFailure(CodeExecutionError::CreateCollision),
                gas_left: FinalChainGas::ZERO,
                output: Vec::new(),
                attempted_contract_address: Some(attempted),
            },
        )
        .map_err(Into::into);
    }

    let checkpoint = journal.checkpoint();
    journal.set_nonce(attempted, rustaxa_types::FinalChainNonce::from_u64(1))?;
    journal.subtract_balance(transaction.sender, transaction.value.value())?;
    journal.add_balance(attempted, transaction.value.value())?;
    observe_frame_enter(&mut observer, |include_bytes| TraceFrameEnter {
        depth: 1,
        kind: TraceFrameKind::Create,
        caller: transaction.sender,
        state_address: attempted,
        code_address: None,
        gas: admitted.action_gas.as_u64(),
        value: transaction.value.value().to_bytes_be(),
        input: frame_bytes(include_bytes, &transaction.input),
        code: frame_bytes(include_bytes, &transaction.input),
        precompile: false,
    });
    let (result, opcode) = match run_revm(
        journal,
        block_hashes,
        native_addresses,
        block,
        transaction,
        attempted,
        transaction.input.clone(),
        Vec::new(),
        admitted,
        profile,
        &mut native,
        &mut observer,
    ) {
        Ok(result) => result,
        Err(error) => {
            journal.revert_checkpoint(checkpoint)?;
            return Err(error);
        }
    };

    let mut gas_left = result.gas.remaining();
    let output = result.output.to_vec();
    let status = match map_terminal(result.result, opcode) {
        Ok(None) => {
            let deposit =
                settle_code_deposit(output.clone(), FinalChainGas::new(gas_left), 24_576, 200);
            match deposit.result {
                Ok(code) => {
                    gas_left = deposit.gas_remaining.as_u64();
                    journal.set_code(attempted, code)?;
                    commit_root_refund(journal, checkpoint, result.gas.refunded())?;
                    FrameSettlementStatus::Success
                }
                Err(error) => {
                    gas_left = 0;
                    crate::journal::duration_journal_no_refund(checkpoint, false, 2);
                    journal.revert_checkpoint(checkpoint)?;
                    FrameSettlementStatus::CodeFailure(error)
                }
            }
        }
        Ok(Some(error)) => {
            crate::journal::duration_journal_no_refund(checkpoint, false, 2);
            journal.revert_checkpoint(checkpoint)?;
            if error != CodeExecutionError::Revert {
                gas_left = 0;
            }
            FrameSettlementStatus::CodeFailure(error)
        }
        Err(error) => {
            journal.revert_checkpoint(checkpoint)?;
            return Err(error);
        }
    };
    observe_settled_root(&mut observer, admitted, gas_left, &status, &output);
    settle(
        journal,
        transaction,
        admitted,
        FrameSettlement {
            status,
            gas_left: FinalChainGas::new(gas_left),
            output,
            attempted_contract_address: Some(attempted),
        },
    )
    .map_err(Into::into)
}

/// Executes code or native dispatch and settles one admitted top-level CALL.
///
/// The caller supplies admitted gas, the selected rules and the pending journal.
/// Code failures return a settled transaction result. A driver error requires
/// the caller to discard the pending journal.
#[allow(
    clippy::too_many_arguments,
    reason = "The admitted call uses separate state, block, trace, and native execution inputs."
)]
pub(crate) fn execute_admitted_call<
    R: ConcreteExecutionRead,
    B: BlockHashRead,
    N: NativeAddressClassifier,
>(
    journal: &mut ExecutionJournal<R>,
    block_hashes: &B,
    native_addresses: &N,
    block: &ExecutionBlockContext,
    transaction: &ExecutionTransaction,
    admitted: &AdmittedTransaction,
    profile: ExecutionProfile,
    mut native: Option<NativeExecution<'_>>,
    mut observer: Option<&mut dyn ExecutionTraceObserver>,
) -> Result<TransactionExecutionResult, ExecutionDriverError> {
    let target = transaction.receiver.expect("call receiver checked");
    let route = classify_native(
        native_addresses,
        native.as_ref(),
        block.period,
        target,
        profile,
    )?;
    if route == NativeRoute::Unsupported {
        return Err(ExecutionDriverError::NativeCallUnavailable { address: target });
    }
    if route != NativeRoute::Ordinary {
        crate::journal::duration_journal_read_role(true, 1, target);
    }
    let ordinary_probe = route == NativeRoute::Ordinary
        && transaction.value.value() != &num_bigint::BigUint::default();
    if ordinary_probe {
        crate::journal::duration_journal_ordinary_metadata(
            "ordinary_probe_entry",
            transaction.sender,
            target,
            transaction.value.value(),
        );
        crate::journal::duration_journal_ordinary_metadata(
            "ordinary_probe_begin",
            transaction.sender,
            target,
            transaction.value.value(),
        );
    }
    let target_metadata = journal.account_metadata(target);
    if ordinary_probe {
        crate::journal::duration_journal_ordinary_metadata(
            "ordinary_probe_end",
            transaction.sender,
            target,
            transaction.value.value(),
        );
    }
    if route != NativeRoute::Ordinary {
        crate::journal::duration_journal_read_role(false, 1, target);
    }
    let target_metadata = target_metadata?;
    if ordinary_probe {
        crate::journal::duration_journal_ordinary_metadata(
            "ordinary_probe_terminal",
            transaction.sender,
            target,
            transaction.value.value(),
        );
    }
    if route == NativeRoute::Ordinary
        && !target_metadata.exists
        && transaction.value.value() == &num_bigint::BigUint::default()
    {
        observe_root_call(&mut observer, transaction, target, admitted, &[], false);
        observe_settled_root(
            &mut observer,
            admitted,
            admitted.action_gas.as_u64(),
            &FrameSettlementStatus::Success,
            &[],
        );
        return settle(
            journal,
            transaction,
            admitted,
            FrameSettlement {
                status: FrameSettlementStatus::Success,
                gas_left: admitted.action_gas,
                output: Vec::new(),
                attempted_contract_address: None,
            },
        )
        .map_err(Into::into);
    }
    let checkpoint = journal.checkpoint();

    crate::journal::duration_journal_read_role(true, 2, transaction.sender);
    let sender = journal.account(transaction.sender);
    crate::journal::duration_journal_read_role(false, 2, transaction.sender);
    let sender = sender?;
    let checked = transaction.sender != [0_u8; 20];
    let insufficient =
        checked && sender.balance.value() < &BigInt::from(transaction.value.value().clone());
    crate::journal::duration_journal_transfer_decision(
        crate::journal::DurationTransferDecisionObservation {
            depth: 0,
            opcode: 0xf1,
            sender: transaction.sender,
            target,
            state_target: target,
            amount: transaction.value.value(),
            balance: Some(sender.balance.value()),
            checked,
            allowed: !insufficient,
        },
    );
    if insufficient {
        omit_frame(&mut observer);
        crate::journal::duration_journal_no_refund(checkpoint, false, 2);
        journal.revert_checkpoint(checkpoint)?;
        let result: Result<TransactionExecutionResult, ExecutionDriverError> = settle(
            journal,
            transaction,
            admitted,
            FrameSettlement {
                status: FrameSettlementStatus::InsufficientBalanceForTransfer,
                gas_left: admitted.action_gas,
                output: Vec::new(),
                attempted_contract_address: None,
            },
        )
        .map_err(Into::into);
        if ordinary_probe && result.is_ok() {
            crate::journal::duration_journal_ordinary_metadata(
                "ordinary_probe_failed",
                transaction.sender,
                target,
                transaction.value.value(),
            );
        }
        return result;
    }
    journal.subtract_balance(transaction.sender, transaction.value.value())?;
    journal.add_balance(target, transaction.value.value())?;
    if route != NativeRoute::Ordinary
        && observer
            .as_ref()
            .is_some_and(|observer| observer.call_frames())
    {
        let code = journal.account_code(target)?;
        observe_root_call(&mut observer, transaction, target, admitted, &code, true);
    }
    let native_outcome = match route {
        NativeRoute::Consensus => {
            let native = native
                .as_mut()
                .expect("consensus route has native execution");
            let id = match native.sequence.allocate(block.period, transaction.position) {
                Ok(id) => id,
                Err(error) => {
                    journal.revert_checkpoint(checkpoint)?;
                    return Err(error);
                }
            };
            let invocation = NativeInvocation {
                id,
                period: block.period,
                depth: 0,
                kind: NativeCallKind::Call,
                is_static: false,
                caller: transaction.sender,
                contract: target,
                state_address: target,
                value: transaction.value.clone(),
                input: transaction.input.clone(),
                supplied_gas: admitted.action_gas,
            };
            Some(invoke_native(journal, native.port, &invocation).map_err(Into::into))
        }
        NativeRoute::Stateless(primitive) => {
            let id = match native
                .as_mut()
                .expect("stateless route has native execution")
                .stateless_sequence
                .allocate(transaction.position)
            {
                Ok(id) => id,
                Err(error) => {
                    journal.revert_checkpoint(checkpoint)?;
                    return Err(error);
                }
            };
            Some(invoke_stateless(
                primitive,
                StatelessInvocation {
                    id,
                    period: block.period,
                    depth: 0,
                    kind: NativeCallKind::Call,
                    is_static: false,
                    caller: transaction.sender,
                    contract: target,
                    state_address: target,
                    value: transaction.value.clone(),
                    input: transaction.input.clone(),
                    supplied_gas: admitted.action_gas,
                },
                profile,
            ))
        }
        NativeRoute::Ordinary | NativeRoute::Unsupported => None,
    };
    if let Some(outcome) = native_outcome {
        let outcome = match outcome {
            Ok(outcome) => outcome,
            Err(error) => {
                journal.revert_checkpoint(checkpoint)?;
                return Err(error);
            }
        };
        let status = native_frame_status(&outcome);
        if observer
            .as_ref()
            .is_some_and(|observer| observer.call_frames())
        {
            // The reference tracer uses the native gas charge as the remaining gas.
            let charge = admitted.action_gas.as_u64() - outcome.gas_left.as_u64();
            observe_settled_root(&mut observer, admitted, charge, &status, &outcome.output);
        }
        crate::journal::duration_journal_no_refund(
            checkpoint,
            outcome.status == CodeExecutionStatus::Success,
            0,
        );
        if outcome.status == CodeExecutionStatus::Success {
            journal.commit_checkpoint(checkpoint)?;
        } else {
            journal.revert_checkpoint(checkpoint)?;
        }
        return settle(
            journal,
            transaction,
            admitted,
            FrameSettlement {
                status,
                gas_left: outcome.gas_left,
                output: outcome.output,
                attempted_contract_address: None,
            },
        )
        .map_err(Into::into);
    }
    let code = journal.account_code(target)?;
    observe_root_call(&mut observer, transaction, target, admitted, &code, false);
    let (result, opcode) = match run_revm(
        journal,
        block_hashes,
        native_addresses,
        block,
        transaction,
        target,
        code,
        transaction.input.clone(),
        admitted,
        profile,
        &mut native,
        &mut observer,
    ) {
        Ok(result) => result,
        Err(error) => {
            journal.revert_checkpoint(checkpoint)?;
            return Err(error);
        }
    };

    let status = match map_terminal(result.result, opcode) {
        Ok(None) => {
            commit_root_refund(journal, checkpoint, result.gas.refunded())?;
            FrameSettlementStatus::Success
        }
        Ok(Some(error)) => {
            crate::journal::duration_journal_no_refund(checkpoint, false, 2);
            journal.revert_checkpoint(checkpoint)?;
            FrameSettlementStatus::CodeFailure(error)
        }
        Err(error) => {
            journal.revert_checkpoint(checkpoint)?;
            return Err(error);
        }
    };
    let gas_left = match &status {
        FrameSettlementStatus::Success
        | FrameSettlementStatus::CodeFailure(CodeExecutionError::Revert) => result.gas.remaining(),
        FrameSettlementStatus::CodeFailure(_)
        | FrameSettlementStatus::InsufficientBalanceForTransfer => 0,
    };
    observe_settled_root(&mut observer, admitted, gas_left, &status, &result.output);
    settle(
        journal,
        transaction,
        admitted,
        FrameSettlement {
            status,
            gas_left: FinalChainGas::new(gas_left),
            output: result.output.to_vec(),
            attempted_contract_address: None,
        },
    )
    .map_err(Into::into)
}

/// Applies the root-local refund delta under its still-open rollback checkpoint.
/// Ordinary periods settle/reset between transactions; TraceRunner deliberately
/// retains a cumulative counter, which can absorb a negative later root delta.
fn commit_root_refund<R: ConcreteExecutionRead>(
    journal: &mut ExecutionJournal<R>,
    checkpoint: JournalCheckpoint,
    delta: i64,
) -> Result<(), ExecutionDriverError> {
    crate::journal::duration_journal_refund_root(checkpoint, delta);
    if let Err(error) = journal.apply_refund_delta(delta) {
        journal.revert_checkpoint(checkpoint)?;
        return Err(if error == JournalError::RefundUnderflow {
            ExecutionDriverError::NegativeRootRefund(delta)
        } else {
            error.into()
        });
    }
    journal.commit_checkpoint(checkpoint)?;
    Ok(())
}
