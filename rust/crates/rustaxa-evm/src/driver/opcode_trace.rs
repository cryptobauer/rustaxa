//! Opcode snapshots and trace rows for the structured RPC tracer.

use super::ExecutionDriverError;
use crate::journal::JournalError;
use crate::profile::CorrectionStage;
use crate::trace::{
    AttemptedSstore, ExecutionTraceObserver, TraceEvent, TraceOpcode, TraceOpcodePhase, TraceWord,
};
use revm::interpreter::interpreter::EthInterpreter;
use revm::interpreter::{InstructionResult, Interpreter};

pub(super) struct TraceBeforeOpcode {
    pub(super) pc: u64,
    pub(super) opcode: u8,
    pub(super) gas: u64,
    pub(super) depth: usize,
    pub(super) state_address: [u8; 20],
    pub(super) stack: Vec<TraceWord>,
    pub(super) memory: Vec<u8>,
    pub(super) memory_cost: u64,
}

pub(super) fn trace_depth(depth: usize) -> Result<u16, ExecutionDriverError> {
    let depth = depth
        .checked_add(1)
        .ok_or(ExecutionDriverError::TraceDepthOverflow(depth))?;
    u16::try_from(depth).map_err(|_| ExecutionDriverError::TraceDepthOverflow(depth))
}

pub(super) fn trace_stack(stack: &revm::interpreter::Stack) -> Vec<TraceWord> {
    stack
        .data()
        .iter()
        .map(|word| word.to_be_bytes::<32>())
        .collect()
}

pub(super) fn attempted_sstore(opcode: u8, stack: &[TraceWord]) -> Option<AttemptedSstore> {
    (opcode == 0x55 && stack.len() >= 2).then(|| AttemptedSstore {
        key: stack[stack.len() - 1],
        value: stack[stack.len() - 2],
    })
}

fn trace_refund(
    opcode: u8,
    interpreter: &Interpreter<EthInterpreter>,
    base_refund: u64,
) -> Result<u64, ExecutionDriverError> {
    let refund = interpreter.gas.refunded();
    base_refund.checked_add_signed(refund).ok_or_else(|| {
        if refund < 0 {
            ExecutionDriverError::TraceNegativeRefund {
                opcode,
                refund,
                base_refund,
            }
        } else {
            JournalError::RefundOverflow.into()
        }
    })
}

pub(super) fn observe_opcode_step(
    observer: &mut dyn ExecutionTraceObserver,
    interpreter: &Interpreter<EthInterpreter>,
    before: TraceBeforeOpcode,
    step: Result<(), InstructionResult>,
    base_refund: u64,
    correction_stage: CorrectionStage,
) -> Result<(), ExecutionDriverError> {
    let fault = match step {
        Ok(())
        | Err(
            InstructionResult::Stop | InstructionResult::Return | InstructionResult::SelfDestruct,
        ) => None,
        Err(InstructionResult::Revert) => Some(InstructionResult::Revert),
        // A CALL to a consensus precompile suspends only to enter the native
        // adapter. Its opcode cost already includes forwarded gas, as in the
        // Go pre-execution logger; native execution emits no bytecode steps.
        Err(InstructionResult::Suspend)
            if before.opcode == 0xf1
                && before.stack.len() >= 7
                && before.stack[before.stack.len() - 2][12..31] == [0; 19]
                && matches!(before.stack[before.stack.len() - 2][31], 0xee | 0xfe) =>
        {
            None
        }
        Err(InstructionResult::OutOfOffset) if before.opcode == 0x3e => {
            Some(InstructionResult::OutOfOffset)
        }
        // Fault rows record actual opcode gas movement and memory. Frame
        // settlement consumes the remaining gas separately.
        Err(
            result @ (InstructionResult::InvalidOperandOOG
            | InstructionResult::OutOfGas
            | InstructionResult::MemoryOOG
            | InstructionResult::MemoryLimitOOG
            | InstructionResult::StackUnderflow),
        ) if before.opcode == 0x3e && correction_stage.checked_return_data_copy() => Some(result),
        Err(result) => {
            return Err(ExecutionDriverError::TraceFactUnavailable {
                opcode: before.opcode,
                result,
            });
        }
    };
    let after_gas = interpreter.gas.remaining();
    let gas_cost =
        before
            .gas
            .checked_sub(after_gas)
            .ok_or(ExecutionDriverError::TraceGasInconsistent {
                opcode: before.opcode,
                before: before.gas,
                after: after_gas,
            })?;
    let refund = trace_refund(before.opcode, interpreter, base_refund)?;
    let after_memory_len = interpreter.memory.len();
    if after_memory_len < before.memory.len() {
        return Err(ExecutionDriverError::TraceMemoryShrank {
            opcode: before.opcode,
            before: before.memory.len(),
            after: after_memory_len,
        });
    }
    let mut expanded_memory = before.memory;
    expanded_memory.resize(after_memory_len, 0);
    let attempted_write = attempted_sstore(before.opcode, &before.stack);
    observer.observe(TraceEvent::Opcode(TraceOpcode {
        pc: before.pc,
        opcode: before.opcode,
        gas: before.gas,
        gas_cost,
        depth: trace_depth(before.depth)?,
        state_address: before.state_address,
        stack: before.stack,
        memory: expanded_memory,
        refund,
        phase: TraceOpcodePhase::BeforeExecution,
        attempted_sstore: attempted_write,
    }));
    if let Some(fault) = fault {
        let stack = trace_stack(&interpreter.stack);
        let attempted_sstore = attempted_sstore(before.opcode, &stack);
        observer.observe(TraceEvent::Opcode(TraceOpcode {
            pc: before.pc,
            opcode: before.opcode,
            gas: before.gas,
            gas_cost,
            depth: trace_depth(before.depth)?,
            state_address: before.state_address,
            stack,
            memory: interpreter.memory.context_memory().to_vec(),
            refund,
            phase: TraceOpcodePhase::Fault(fault),
            attempted_sstore,
        }));
    }
    Ok(())
}
