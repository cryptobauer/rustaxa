//! Call-frame observations for root and nested execution.

use super::ExecutionDriverError;
use super::frame_result::map_terminal;
use super::opcode_trace::trace_depth;
use crate::contracts::ExecutionTransaction;
use crate::envelope::{AdmittedTransaction, FrameSettlementStatus};
use crate::trace::{
    ExecutionTraceObserver, TraceEvent, TraceFrameEnter, TraceFrameExit, TraceFrameKind,
};
use revm::interpreter::InterpreterResult;

pub(super) fn observe_frame_enter(
    observer: &mut Option<&mut dyn ExecutionTraceObserver>,
    frame: impl FnOnce(bool) -> TraceFrameEnter,
) {
    if let Some(observer) = observer.as_mut().filter(|observer| observer.call_frames()) {
        observer.observe(TraceEvent::FrameEnter(frame(observer.frame_bytes())));
    }
}

pub(super) fn omit_frame(observer: &mut Option<&mut dyn ExecutionTraceObserver>) {
    if let Some(observer) = observer.as_mut().filter(|observer| observer.call_frames()) {
        observer.omit_frame();
    }
}

pub(super) fn observe_frame_exit(
    observer: &mut Option<&mut dyn ExecutionTraceObserver>,
    frame: impl FnOnce() -> TraceFrameExit,
    output: &[u8],
) {
    if let Some(observer) = observer.as_mut().filter(|observer| observer.call_frames()) {
        observer.observe_frame_exit(frame(), output);
    }
}

pub(super) fn observe_root_call(
    observer: &mut Option<&mut dyn ExecutionTraceObserver>,
    transaction: &ExecutionTransaction,
    target: [u8; 20],
    admitted: &AdmittedTransaction,
    code: &[u8],
    precompile: bool,
) {
    observe_frame_enter(observer, |include_bytes| TraceFrameEnter {
        depth: 1,
        kind: TraceFrameKind::Call,
        caller: transaction.sender,
        state_address: target,
        code_address: Some(target),
        gas: admitted.action_gas.as_u64(),
        value: transaction.value.value().to_bytes_be(),
        input: frame_bytes(include_bytes, &transaction.input),
        code: frame_bytes(include_bytes, code),
        precompile,
    });
}

pub(super) fn observe_settled_root(
    observer: &mut Option<&mut dyn ExecutionTraceObserver>,
    admitted: &AdmittedTransaction,
    remaining_gas: u64,
    status: &FrameSettlementStatus,
    output: &[u8],
) {
    observe_frame_exit(
        observer,
        || TraceFrameExit {
            depth: 1,
            supplied_gas: admitted.action_gas.as_u64(),
            remaining_gas,
            error: match status {
                FrameSettlementStatus::CodeFailure(error) => Some(error.clone()),
                _ => None,
            },
            output: Vec::new(),
        },
        output,
    );
}

pub(super) fn observe_child_exit(
    observer: &mut Option<&mut dyn ExecutionTraceObserver>,
    depth: usize,
    opcode: u8,
    result: &InterpreterResult,
) -> Result<(), ExecutionDriverError> {
    if let Some(observer) = observer.as_mut().filter(|observer| observer.call_frames()) {
        observer.observe_frame_exit(
            TraceFrameExit {
                depth: trace_depth(depth)?,
                supplied_gas: result.gas.limit(),
                remaining_gas: if observer.opcode_rows() || result.result.is_ok_or_revert() {
                    result.gas.remaining()
                } else {
                    0
                },
                error: map_terminal(result.result, opcode)?,
                output: Vec::new(),
            },
            &result.output,
        );
    }
    Ok(())
}

pub(super) fn frame_bytes(include: bool, bytes: &[u8]) -> Vec<u8> {
    if include { bytes.to_vec() } else { Vec::new() }
}
