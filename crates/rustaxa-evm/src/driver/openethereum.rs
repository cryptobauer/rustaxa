//! OpenEthereum opcode admission, gas quotation, and trace rows.

use super::ExecutionDriverError;
use super::opcode_trace::{TraceBeforeOpcode, attempted_sstore, trace_depth, trace_stack};
use crate::contracts::BlockHashRead;
use crate::host::{HostError, JournalHost};
use crate::openethereum_trace::stack_effect;
use crate::profile::ExecutionProfile;
use crate::trace::{ExecutionTraceObserver, TraceEvent, TraceOpcode, TraceOpcodePhase, TraceWord};
use revm::context_interface::{
    Host,
    cfg::{GasId, GasParams},
};
use revm::interpreter::interpreter::EthInterpreter;
use revm::interpreter::interpreter_types::RuntimeFlag;
use revm::interpreter::{InstructionResult, Interpreter};
use revm::primitives::U256;
use rustaxa_types::concrete_state::execution::ConcreteExecutionRead;

fn openethereum_opcode_available(opcode: u8, profile: ExecutionProfile) -> bool {
    match opcode {
        0x5c | 0x5d => profile.cacti(),
        0x5e => profile.ficus(),
        0x00..=0x0b
        | 0x10..=0x1d
        | 0x20
        | 0x30..=0x47
        | 0x50..=0x5b
        | 0x5f..=0xa4
        | 0xb3
        | 0xb4
        | 0xf0..=0xf5
        | 0xfa
        | 0xfd
        | 0xff => true,
        _ => false,
    }
}

fn openethereum_admission(
    opcode: u8,
    stack: &[TraceWord],
    is_static: bool,
) -> Option<InstructionResult> {
    use InstructionResult as I;
    let (inputs, outputs) = stack_effect(opcode)?;
    if stack.len() < inputs {
        return Some(I::StackUnderflow);
    }
    if stack.len() - inputs + outputs > 1024 {
        return Some(I::StackOverflow);
    }
    let writes = matches!(opcode, 0x55 | 0xa0..=0xa4 | 0xf0 | 0xf5 | 0xff);
    let transfers = opcode == 0xf1
        && stack
            .iter()
            .rev()
            .nth(2)
            .is_some_and(|word| *word != [0; 32]);
    (is_static && (writes || transfers)).then_some(I::StateChangeDuringStaticCall)
}

// The pinned Go gas table squares the word count in a uint64 before division.
fn trace_memory_cost(words: u64, gas: &GasParams) -> u64 {
    words * gas.get(GasId::memory_linear_cost())
        + words.wrapping_mul(words) / gas.get(GasId::memory_quadratic_reduction())
}

fn openethereum_gas_quote<R: ConcreteExecutionRead, B: BlockHashRead>(
    host: &mut JournalHost<'_, R, B>,
    before: &TraceBeforeOpcode,
    static_cost: u16,
) -> Result<Option<u64>, HostError> {
    let word = |offset| {
        before
            .stack
            .iter()
            .rev()
            .nth(offset)
            .map_or(U256::ZERO, |word| U256::from_be_bytes(*word))
    };
    let end = |offset, len: U256| {
        if len.is_zero() {
            U256::ZERO
        } else {
            word(offset).wrapping_add(len)
        }
    };
    let memory = match before.opcode {
        0x20 | 0xa0..=0xa4 | 0xf3 | 0xfd => end(0, word(1)),
        0x37 | 0x39 | 0x3e => end(0, word(2)),
        0x3c => end(1, word(3)),
        0x51 | 0x52 => end(0, U256::from(32)),
        0x53 => end(0, U256::from(1)),
        0x5e => end(0, word(2)).max(end(1, word(2))),
        0xf0 | 0xf5 => end(1, word(2)),
        0xf1 | 0xf2 => end(3, word(4)).max(end(5, word(6))),
        0xf4 | 0xfa => end(2, word(3)).max(end(4, word(5))),
        _ => U256::ZERO,
    };
    let Ok(memory) = u64::try_from(memory) else {
        return Ok(None);
    };
    let words = memory.div_ceil(32);
    let Some(bytes) = words.checked_mul(32) else {
        return Ok(None);
    };
    if bytes > 0xff_ffff_ffe0 {
        return Ok(Some(0));
    }
    let gas = host.gas_params();
    let expansion = trace_memory_cost(words, gas).saturating_sub(before.memory_cost);
    let base = u64::from(static_cost);
    let cost = match before.opcode {
        0x0a => Some(base + gas.exp_cost(word(1))),
        0x20 => u64::try_from(word(1))
            .ok()
            .map(|len| base.saturating_add(gas.keccak256_cost(len as usize))),
        0x37 | 0x39 | 0x3e | 0x5e => u64::try_from(word(2))
            .ok()
            .map(|len| 3_u64.saturating_add(gas.copy_cost(len as usize))),
        0x3c => u64::try_from(word(3))
            .ok()
            .map(|len| 700_u64.saturating_add(gas.copy_cost(len as usize))),
        0x55 => Some(host.trace_sstore_cost(before.state_address, word(0), word(1))?),
        0xa0..=0xa4 => u64::try_from(word(1))
            .ok()
            .map(|len| base.saturating_add(gas.log_cost(before.opcode - 0xa0, len))),
        0xf1 | 0xf2 | 0xf4 | 0xfa => {
            let mut base = 700 + expansion;
            if matches!(before.opcode, 0xf1 | 0xf2) && !word(2).is_zero() {
                base += 9_000;
                if before.opcode == 0xf1 && host.trace_ext_account_empty(word(1))? {
                    base += 25_000;
                }
            }
            let available = before.gas.wrapping_sub(base);
            let forwarded =
                (available - available / 64).min(u64::try_from(word(0)).unwrap_or(u64::MAX));
            return Ok(Some(base.checked_add(forwarded).unwrap_or(0)));
        }
        0xf0 => Some(32_000),
        0xf5 => u64::try_from(word(2))
            .ok()
            .map(|len| 32_000_u64.saturating_add(gas.keccak256_cost(len as usize))),
        0xff => Some(
            if host.trace_ext_account_empty(word(0))?
                && host.trace_source_has_balance(before.state_address)?
            {
                30_000
            } else {
                5_000
            },
        ),
        _ => Some(base),
    };
    Ok(Some(
        cost.and_then(|cost| cost.checked_add(expansion))
            .unwrap_or(0),
    ))
}

#[allow(
    clippy::too_many_arguments,
    reason = "Opcode tracing needs both interpreter state and frame context."
)]
pub(super) fn observe_openethereum_step<R: ConcreteExecutionRead, B: BlockHashRead>(
    observer: &mut dyn ExecutionTraceObserver,
    host: &mut JournalHost<'_, R, B>,
    interpreter: &Interpreter<EthInterpreter>,
    before: TraceBeforeOpcode,
    step: Result<(), InstructionResult>,
    forwarded_create_gas: u64,
    static_cost: u16,
    profile: ExecutionProfile,
    previous_cost: &mut u64,
) -> Result<(), ExecutionDriverError> {
    use InstructionResult as I;
    let mut fault = step
        .err()
        .filter(|result| !matches!(result, I::Stop | I::Return | I::SelfDestruct | I::Suspend));
    let gas_fault = matches!(
        fault,
        Some(I::OutOfGas | I::MemoryOOG | I::MemoryLimitOOG | I::InvalidOperandOOG)
    );
    let static_fault = matches!(
        fault,
        Some(I::StateChangeDuringStaticCall | I::CallNotAllowedInsideStatic)
    );
    if gas_fault || static_fault {
        fault = if openethereum_opcode_available(before.opcode, profile) {
            openethereum_admission(
                before.opcode,
                &before.stack,
                interpreter.runtime_flag.is_static(),
            )
            .or(fault)
        } else {
            Some(I::NotActivated)
        };
    }
    let after_gas = interpreter.gas.remaining();
    let charged = before
        .gas
        .wrapping_sub(after_gas)
        .wrapping_sub(forwarded_create_gas);
    let transient_write_fault =
        matches!(before.opcode, 0x5d | 0xb4) && fault == Some(I::StateChangeDuringStaticCall);
    let before_cost = match fault {
        _ if transient_write_fault => charged,
        Some(
            I::StackUnderflow
            | I::StackOverflow
            | I::OpcodeNotFound
            | I::InvalidFEOpcode
            | I::NotActivated
            | I::StateChangeDuringStaticCall
            | I::CallNotAllowedInsideStatic,
        ) => *previous_cost,
        Some(I::OutOfGas | I::MemoryOOG | I::MemoryLimitOOG | I::InvalidOperandOOG) => {
            openethereum_gas_quote(host, &before, static_cost)
                .map_err(ExecutionDriverError::Host)?
                .unwrap_or(*previous_cost)
        }
        _ => charged,
    };
    let depth = trace_depth(before.depth)?;
    let log_row = |stack: Vec<TraceWord>, memory, phase| TraceOpcode {
        pc: before.pc,
        opcode: before.opcode,
        gas: before.gas,
        gas_cost: before_cost,
        depth,
        state_address: before.state_address,
        attempted_sstore: attempted_sstore(before.opcode, &stack),
        stack,
        memory,
        refund: 0,
        phase,
    };
    match fault {
        Some(fault)
            if transient_write_fault
                || matches!(fault, I::Revert | I::InvalidJump | I::OutOfOffset) =>
        {
            let mut memory = before.memory;
            memory.resize(interpreter.memory.len(), 0);
            observer.observe(TraceEvent::Opcode(log_row(
                before.stack,
                memory,
                TraceOpcodePhase::BeforeExecution,
            )));
            observer.observe(TraceEvent::Opcode(log_row(
                trace_stack(&interpreter.stack),
                interpreter.memory.context_memory().to_vec(),
                TraceOpcodePhase::Fault(fault),
            )));
        }
        Some(fault) => observer.observe(TraceEvent::Opcode(log_row(
            before.stack,
            before.memory,
            TraceOpcodePhase::Fault(fault),
        ))),
        None => {
            let mut memory = before.memory;
            memory.resize(interpreter.memory.len(), 0);
            observer.observe(TraceEvent::Opcode(log_row(
                before.stack,
                memory,
                TraceOpcodePhase::BeforeExecution,
            )));
        }
    }
    *previous_cost = before_cost;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maximum_memory_quote_matches_the_pinned_go_gas_table() {
        // The reference value comes from core/vm/gas_test.go, TestMemoryGasCost.
        let words = 0xff_ffff_ffe0 / 32;
        assert_eq!(
            trace_memory_cost(words, &ExecutionProfile::new(false).gas_params()),
            36_028_899_963_961_341
        );
    }
}
