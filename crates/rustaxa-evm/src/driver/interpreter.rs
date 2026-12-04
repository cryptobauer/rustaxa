//! Iterative REVM frame execution and rollback on driver errors.

use super::call_frame::prepare_call_frame;
use super::create_frame::prepare_create_frame;
use super::frame_result::{
    immediate_result, insert_call_result, insert_create_result, settle_call_checkpoint,
    settle_create_result,
};
use super::frame_trace::observe_child_exit;
use super::opcode_trace::{TraceBeforeOpcode, observe_opcode_step, trace_stack};
use super::openethereum::observe_openethereum_step;
use super::{
    ActiveFrame, ExecutionDriverError, NativeAddressClassifier, NativeExecution, ParentInsertion,
    PendingFrameKind,
};
use crate::contracts::{
    BlockHashRead, ExecutionBlockContext, ExecutionTransaction, ExecutionTransactionKind,
};
use crate::envelope::AdmittedTransaction;
use crate::host::JournalHost;
use crate::journal::ExecutionJournal;
use crate::profile::ExecutionProfile;
use crate::trace::ExecutionTraceObserver;
use revm::bytecode::Bytecode;
use revm::interpreter::interpreter::{EthInterpreter, ExtBytecode};
use revm::interpreter::interpreter_types::{Jumps, LoopControl};
use revm::interpreter::{
    CallInput, FrameInput, InputsImpl, InstructionResult, Interpreter, InterpreterAction,
    SharedMemory,
};
use revm::primitives::hardfork::SpecId;
use revm::primitives::{Address, Bytes, U256};
use rustaxa_types::concrete_state::execution::ConcreteExecutionRead;

#[allow(
    clippy::too_many_arguments,
    reason = "Keep the interpreter state and its execution ports explicit for each frame."
)]
pub(super) fn run_revm<R: ConcreteExecutionRead, B: BlockHashRead, N: NativeAddressClassifier>(
    journal: &mut ExecutionJournal<R>,
    block_hashes: &B,
    native_addresses: &N,
    block: &ExecutionBlockContext,
    transaction: &ExecutionTransaction,
    target: [u8; 20],
    code: Vec<u8>,
    input: Vec<u8>,
    admitted: &AdmittedTransaction,
    profile: ExecutionProfile,
    native: &mut Option<NativeExecution<'_>>,
    observer: &mut Option<&mut dyn ExecutionTraceObserver>,
) -> Result<(revm::interpreter::InterpreterResult, u8), ExecutionDriverError> {
    // Go CALL skips interpreter entry for empty code; CREATE still executes
    // empty initcode and observes STOP. Preserve that operation distinction.
    if code.is_empty()
        && matches!(
            transaction.kind,
            ExecutionTransactionKind::Call | ExecutionTransactionKind::System
        )
    {
        return Ok((
            immediate_result(InstructionResult::Stop, admitted.action_gas.as_u64()),
            0,
        ));
    }
    let mut interpreter = Interpreter::<EthInterpreter>::new(
        SharedMemory::new(),
        ExtBytecode::new(Bytecode::new_legacy(Bytes::from(code))),
        InputsImpl {
            target_address: Address::from(target),
            bytecode_address: Some(Address::from(target)),
            caller_address: Address::from(transaction.sender),
            input: CallInput::Bytes(Bytes::from(input)),
            call_value: U256::from_be_bytes(transaction.value.low_word()),
            depth: 0,
        },
        false,
        SpecId::ISTANBUL,
        admitted.action_gas.as_u64(),
    );
    profile.configure_interpreter(&mut interpreter);
    let mut frames = vec![ActiveFrame {
        memory: journal.native_memory_frame(),
        interpreter,
        insertion: ParentInsertion::Root,
        full_value: transaction.value.value().clone(),
        last_opcode: 0,
        trace_cost: 0,
    }];

    loop {
        let action = {
            let active = frames.last_mut().expect("root frame remains active");
            match run_until_action(
                &mut active.interpreter,
                &mut active.memory,
                journal,
                block_hashes,
                block,
                transaction,
                profile,
                &mut active.last_opcode,
                &mut active.trace_cost,
                observer,
            ) {
                Ok(action) => action,
                Err(error) => {
                    unwind_active_frames(journal, &frames)?;
                    return Err(error);
                }
            }
        };

        match action {
            InterpreterAction::Return(result) => {
                let active = frames.pop().expect("returning frame exists");
                journal.release_native_memory(active.memory);
                let frame_depth = active.interpreter.input.depth;
                match active.insertion {
                    ParentInsertion::Root => return Ok((result, active.last_opcode)),
                    ParentInsertion::Call {
                        checkpoint,
                        return_memory,
                    } => {
                        if let Err(error) =
                            settle_call_checkpoint(journal, checkpoint, result.result)
                        {
                            unwind_active_frames(journal, &frames)?;
                            return Err(error);
                        }
                        let parent = frames.last_mut().expect("child call has parent");
                        parent.interpreter.memory.free_child_context();
                        let before = parent.interpreter.gas.refunded();
                        let child = result.gas.refunded();
                        let success = result.result.is_ok();
                        if let Err(error) =
                            observe_child_exit(observer, frame_depth, active.last_opcode, &result)
                        {
                            unwind_active_frames(journal, &frames)?;
                            return Err(error);
                        }
                        insert_call_result(&mut parent.interpreter, result, return_memory);
                        crate::journal::duration_journal_refund_frame(
                            false,
                            frame_depth,
                            checkpoint,
                            before,
                            child,
                            parent.interpreter.gas.refunded(),
                            success,
                        );
                    }
                    ParentInsertion::Create {
                        checkpoint,
                        attempted_address,
                    } => {
                        let result = match settle_create_result(
                            journal,
                            checkpoint,
                            attempted_address,
                            result,
                        ) {
                            Ok(result) => result,
                            Err(error) => {
                                unwind_active_frames(journal, &frames)?;
                                return Err(error);
                            }
                        };
                        let parent = frames.last_mut().expect("child creation has parent");
                        parent.interpreter.memory.free_child_context();
                        let before = parent.interpreter.gas.refunded();
                        let child = result.gas.refunded();
                        let success = result.result.is_ok();
                        if let Err(error) =
                            observe_child_exit(observer, frame_depth, active.last_opcode, &result)
                        {
                            unwind_active_frames(journal, &frames)?;
                            return Err(error);
                        }
                        insert_create_result(&mut parent.interpreter, attempted_address, result);
                        crate::journal::duration_journal_refund_frame(
                            false,
                            frame_depth,
                            checkpoint,
                            before,
                            child,
                            parent.interpreter.gas.refunded(),
                            success,
                        );
                    }
                }
            }
            InterpreterAction::NewFrame(FrameInput::Call(inputs)) => {
                let child = match prepare_call_frame(
                    journal,
                    native_addresses,
                    block,
                    profile,
                    frames.last_mut().expect("call parent exists"),
                    *inputs,
                    transaction.position,
                    native,
                    observer,
                ) {
                    Ok(child) => child,
                    Err(error) => {
                        unwind_active_frames(journal, &frames)?;
                        return Err(error);
                    }
                };
                if let Some(child) = child {
                    let checkpoint = match &child.insertion {
                        ParentInsertion::Call { checkpoint, .. }
                        | ParentInsertion::Create { checkpoint, .. } => *checkpoint,
                        ParentInsertion::Root => unreachable!("child cannot be root"),
                    };
                    let parent = frames
                        .last()
                        .expect("child frame has parent")
                        .interpreter
                        .gas
                        .refunded();
                    crate::journal::duration_journal_refund_frame(
                        true,
                        child.interpreter.input.depth,
                        checkpoint,
                        parent,
                        0,
                        parent,
                        false,
                    );
                    frames.push(child);
                }
            }
            InterpreterAction::NewFrame(FrameInput::Create(inputs)) => {
                let child = match prepare_create_frame(
                    journal,
                    profile,
                    frames.last_mut().expect("creation parent exists"),
                    *inputs,
                    observer,
                ) {
                    Ok(child) => child,
                    Err(error) => {
                        unwind_active_frames(journal, &frames)?;
                        return Err(error);
                    }
                };
                if let Some(child) = child {
                    let checkpoint = match &child.insertion {
                        ParentInsertion::Call { checkpoint, .. }
                        | ParentInsertion::Create { checkpoint, .. } => *checkpoint,
                        ParentInsertion::Root => unreachable!("child cannot be root"),
                    };
                    let parent = frames
                        .last()
                        .expect("child frame has parent")
                        .interpreter
                        .gas
                        .refunded();
                    crate::journal::duration_journal_refund_frame(
                        true,
                        child.interpreter.input.depth,
                        checkpoint,
                        parent,
                        0,
                        parent,
                        false,
                    );
                    frames.push(child);
                }
            }
            InterpreterAction::NewFrame(FrameInput::Empty) => {
                unwind_active_frames(journal, &frames)?;
                return Err(ExecutionDriverError::PendingFrameUnavailable(
                    PendingFrameKind::Empty,
                ));
            }
        }
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "The interpreter step uses the live frame state and optional trace sinks."
)]
fn run_until_action<R: ConcreteExecutionRead, B: BlockHashRead>(
    interpreter: &mut Interpreter<EthInterpreter>,
    memory: &mut crate::borrowed_memory::FrameMemory,
    journal: &mut ExecutionJournal<R>,
    block_hashes: &B,
    block: &ExecutionBlockContext,
    transaction: &ExecutionTransaction,
    profile: ExecutionProfile,
    last_opcode: &mut u8,
    trace_cost: &mut u64,
    observer: &mut Option<&mut dyn ExecutionTraceObserver>,
) -> Result<InterpreterAction, ExecutionDriverError> {
    journal.synchronize_native_memory(memory, &interpreter.memory.context_memory());
    let base_refund = journal.refund();
    let (table, costs) = profile.execution_instruction_table::<JournalHost<'_, R, B>>();
    let mut host = JournalHost::new(
        journal,
        block_hashes,
        block,
        transaction,
        profile.gas_params(),
    );
    loop {
        if observer.as_ref().is_some_and(|observer| {
            !observer.allow_step(interpreter.input.depth, interpreter.memory.len())
        }) {
            return Err(ExecutionDriverError::TraceStopped);
        }
        *last_opcode = interpreter.bytecode.opcode();
        let trace_before = observer
            .as_ref()
            .filter(|observer| observer.opcode_rows())
            .map(|_| TraceBeforeOpcode {
                pc: interpreter.bytecode.pc() as u64,
                opcode: *last_opcode,
                gas: interpreter.gas.remaining(),
                depth: interpreter.input.depth,
                state_address: interpreter.input.target_address.into_array(),
                stack: trace_stack(&interpreter.stack),
                memory: interpreter.memory.context_memory().to_vec(),
                memory_cost: interpreter.gas.memory().expansion_cost,
            });
        let refund_before = interpreter.gas.refunded();
        let refund_pc = interpreter.bytecode.pc() as u64;
        let refund_depth = interpreter.input.depth;
        crate::journal::duration_journal_consumer(true, refund_depth, refund_pc, *last_opcode);
        if observer
            .as_ref()
            .is_some_and(|observer| observer.call_frames() && observer.opcode_rows())
        {
            host.capture_trace_gas();
        }
        let step = interpreter.step(&table, &costs, &mut host);
        if observer.as_ref().is_some_and(|observer| {
            !observer.allow_step(interpreter.input.depth, interpreter.memory.len())
        }) {
            return Err(ExecutionDriverError::TraceStopped);
        }
        host.synchronize_native_memory(memory, &interpreter.memory.context_memory());
        crate::journal::duration_journal_consumer(false, refund_depth, refund_pc, *last_opcode);
        if matches!(*last_opcode, 0x55 | 0xff) {
            crate::journal::duration_journal_refund_opcode(
                refund_depth,
                refund_pc,
                *last_opcode,
                refund_before,
                interpreter.gas.refunded(),
                matches!(&step, Ok(()) | Err(InstructionResult::SelfDestruct)),
            );
        }
        if let (Some(before), Some(observer)) = (trace_before, observer.as_mut()) {
            if let Some(error) = host.take_error() {
                return Err(ExecutionDriverError::Host(error));
            }
            if step == Err(InstructionResult::FatalExternalError) && *last_opcode == 0x3e {
                return Err(ExecutionDriverError::ReferenceInstructionPanic(0x3e));
            }
            if observer.call_frames() {
                let forwarded_create_gas = match interpreter.bytecode.action().as_ref() {
                    Some(InterpreterAction::NewFrame(FrameInput::Create(inputs))) => {
                        inputs.gas_limit()
                    }
                    _ => 0,
                };
                observe_openethereum_step(
                    &mut **observer,
                    &mut host,
                    interpreter,
                    before,
                    step,
                    forwarded_create_gas,
                    costs[usize::from(*last_opcode)],
                    profile,
                    trace_cost,
                )?;
            } else {
                observe_opcode_step(
                    &mut **observer,
                    interpreter,
                    before,
                    step,
                    base_refund,
                    profile.correction_stage(),
                )?;
            }
        }
        match step {
            Ok(()) => {
                if let Some(error) = host.take_error() {
                    return Err(ExecutionDriverError::Host(error));
                }
            }
            Err(result) => {
                if result == InstructionResult::FatalExternalError && *last_opcode == 0x3e {
                    return Err(ExecutionDriverError::ReferenceInstructionPanic(0x3e));
                }
                if let Some(error) = host.take_error() {
                    return Err(ExecutionDriverError::Host(error));
                }
                if interpreter.bytecode.action().is_none() {
                    interpreter.halt(result);
                }
                return Ok(interpreter.take_next_action());
            }
        }
    }
}

fn unwind_active_frames<R: ConcreteExecutionRead>(
    journal: &mut ExecutionJournal<R>,
    frames: &[ActiveFrame],
) -> Result<(), ExecutionDriverError> {
    for frame in frames.iter().rev() {
        match frame.insertion {
            ParentInsertion::Root => {}
            ParentInsertion::Call { checkpoint, .. }
            | ParentInsertion::Create { checkpoint, .. } => {
                journal.revert_checkpoint(checkpoint)?;
            }
        }
    }
    Ok(())
}
