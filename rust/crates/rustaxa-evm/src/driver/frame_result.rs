//! Checkpoint settlement and transfer of child results to the parent interpreter.

use super::ExecutionDriverError;
use crate::contracts::{CodeExecutionError, CodeExecutionStatus};
use crate::frame::settle_code_deposit;
use crate::journal::{ExecutionJournal, JournalCheckpoint};
use crate::native::NativeFrameOutcome;
use revm::handler::handle_reservoir_remaining_gas;
use revm::interpreter::interpreter::EthInterpreter;
use revm::interpreter::interpreter_types::ReturnData;
use revm::interpreter::{Gas, InstructionResult, Interpreter, InterpreterResult};
use revm::primitives::{Bytes, U256};
use rustaxa_types::FinalChainGas;
use rustaxa_types::concrete_state::execution::ConcreteExecutionRead;

pub(super) fn settle_call_checkpoint<R: ConcreteExecutionRead>(
    journal: &mut ExecutionJournal<R>,
    checkpoint: JournalCheckpoint,
    result: InstructionResult,
) -> Result<(), ExecutionDriverError> {
    if result.is_ok() {
        journal.commit_checkpoint(checkpoint)?;
    } else {
        journal.revert_checkpoint(checkpoint)?;
    }
    Ok(())
}

pub(super) fn settle_create_result<R: ConcreteExecutionRead>(
    journal: &mut ExecutionJournal<R>,
    checkpoint: JournalCheckpoint,
    attempted_address: [u8; 20],
    mut result: InterpreterResult,
) -> Result<InterpreterResult, ExecutionDriverError> {
    if result.result.is_ok() {
        let deposit = settle_code_deposit(
            result.output.to_vec(),
            FinalChainGas::new(result.gas.remaining()),
            24_576,
            200,
        );
        match deposit.result {
            Ok(code) => {
                result.gas.set_remaining(deposit.gas_remaining.as_u64());
                if let Err(error) = journal.set_code(attempted_address, code) {
                    journal.revert_checkpoint(checkpoint)?;
                    return Err(error.into());
                }
                journal.commit_checkpoint(checkpoint)?;
            }
            Err(error) => {
                result.result = match error {
                    CodeExecutionError::ContractSize => InstructionResult::CreateContractSizeLimit,
                    CodeExecutionError::CodeDepositOutOfGas => InstructionResult::OutOfGas,
                    other => {
                        journal.revert_checkpoint(checkpoint)?;
                        return Err(ExecutionDriverError::UnsupportedTerminal(format!(
                            "unexpected code deposit error: {other:?}"
                        )));
                    }
                };
                result.gas.spend_all();
                journal.revert_checkpoint(checkpoint)?;
            }
        }
    } else {
        journal.revert_checkpoint(checkpoint)?;
    }
    Ok(result)
}

pub(super) fn insert_call_result(
    parent: &mut Interpreter<EthInterpreter>,
    mut child: InterpreterResult,
    return_memory: std::ops::Range<usize>,
) {
    let result = child.result;
    let copy_len = return_memory.len().min(child.output.len());
    parent.return_data.set_buffer(child.output.clone());
    let _ = parent.stack.push(if result.is_ok() {
        U256::from(1)
    } else {
        U256::ZERO
    });
    if result.is_ok_or_revert() && copy_len != 0 {
        parent.memory.set(
            return_memory.start,
            &parent.return_data.buffer()[..copy_len],
        );
    }
    handle_reservoir_remaining_gas(result, parent.gas.tracker_mut(), child.gas.tracker_mut());
}

pub(super) fn insert_native_call_result(
    parent: &mut Interpreter<EthInterpreter>,
    outcome: NativeFrameOutcome,
    return_memory: std::ops::Range<usize>,
) {
    let success = outcome.status == CodeExecutionStatus::Success;
    let copy_len = return_memory.len().min(outcome.output.len());
    parent.return_data.set_buffer(Bytes::from(outcome.output));
    let _ = parent
        .stack
        .push(if success { U256::from(1) } else { U256::ZERO });
    if success && copy_len != 0 {
        parent.memory.set(
            return_memory.start,
            &parent.return_data.buffer()[..copy_len],
        );
    }
    parent.gas.erase_cost(outcome.gas_left.as_u64());
}

pub(super) fn insert_create_result(
    parent: &mut Interpreter<EthInterpreter>,
    attempted_address: [u8; 20],
    mut child: InterpreterResult,
) {
    let result = child.result;
    if result == InstructionResult::Revert {
        parent.return_data.set_buffer(child.output.clone());
    } else {
        parent.return_data.clear();
    }
    handle_reservoir_remaining_gas(result, parent.gas.tracker_mut(), child.gas.tracker_mut());
    let _ = parent.stack.push(if result.is_ok() {
        U256::from_be_slice(&attempted_address)
    } else {
        U256::ZERO
    });
}

pub(super) fn immediate_result(result: InstructionResult, gas_limit: u64) -> InterpreterResult {
    InterpreterResult {
        result,
        output: Bytes::new(),
        gas: Gas::new(gas_limit),
    }
}

pub(super) fn spent_result(result: InstructionResult, gas_limit: u64) -> InterpreterResult {
    let mut result = immediate_result(result, gas_limit);
    result.gas.spend_all();
    result
}

pub(super) fn map_terminal(
    result: revm::interpreter::InstructionResult,
    opcode: u8,
) -> Result<Option<CodeExecutionError>, ExecutionDriverError> {
    use revm::interpreter::InstructionResult as I;
    let mapped = match result {
        I::Stop | I::Return | I::SelfDestruct => None,
        I::Revert => Some(CodeExecutionError::Revert),
        I::InvalidOperandOOG if opcode == 0x3e => Some(CodeExecutionError::GasUintOverflow),
        I::OutOfGas
        | I::MemoryOOG
        | I::MemoryLimitOOG
        | I::PrecompileOOG
        | I::InvalidOperandOOG
        | I::ReentrancySentryOOG => Some(CodeExecutionError::OutOfGas),
        I::OpcodeNotFound | I::InvalidFEOpcode | I::NotActivated => {
            Some(CodeExecutionError::InvalidOpcode(opcode))
        }
        I::StackUnderflow => Some(CodeExecutionError::StackUnderflow),
        I::StackOverflow => Some(CodeExecutionError::StackOverflow),
        I::CallNotAllowedInsideStatic | I::StateChangeDuringStaticCall => {
            Some(CodeExecutionError::StaticViolation)
        }
        I::CallTooDeep => Some(CodeExecutionError::Depth),
        I::CreateCollision => Some(CodeExecutionError::CreateCollision),
        I::CreateContractSizeLimit => Some(CodeExecutionError::ContractSize),
        I::InvalidJump => Some(CodeExecutionError::InvalidJump),
        I::OutOfOffset => Some(CodeExecutionError::ReturnDataOutOfBounds),
        other => {
            return Err(ExecutionDriverError::UnsupportedTerminal(format!(
                "{other:?}"
            )));
        }
    };
    Ok(mapped)
}
