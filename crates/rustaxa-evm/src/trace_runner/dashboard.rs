//! Bounded, disposable replay of a finalized transaction and its prefix.

use super::{execute_traced, preceding_state};
use crate::committed_reader::BorrowedCommitted;
use crate::contracts::{
    BlockHashRead, BlockHashReadError, CodeExecutionError, CodeExecutionStatus,
    ExecutionBlockContext, ExecutionTransaction, TransactionExecutionResult,
};
use crate::driver::{ExecutionDriverError, NativeAddressClassifier};
use crate::envelope::{EnvelopeError, EnvelopeRules};
use crate::host::HostError;
use crate::journal::{DashboardState, DashboardStateError, JournalError, SettledTransaction};
use crate::profile::ExecutionProfile;
use crate::trace::{ExecutionTraceObserver, TraceEvent, TraceFrameExit, TraceFrameKind};
use anyhow::{Result, ensure};
use num_bigint::BigUint;
use rustaxa_types::{
    concrete_state::{ConcreteReadError, ConcreteStateRead, execution::ConcreteExecutionRead},
    dashboard_replay::{ReplayKind, ReplayStatus},
};
use serde_json::{Value, json};

const MAX_GAS: u64 = 8_000_000;
const MAX_FRAME_MEMORY: usize = 128 * 1024;
const MAX_DEPTH: usize = 64;
const MAX_FRAMES: usize = 192;
const MAX_REVERT_BYTES_PER_FRAME: usize = 256;
const MAX_REVERT_BYTES_TOTAL: usize = 16 * 1024;

/// Finalized inputs to the execution stage of one dashboard replay.
pub struct DashboardReplay<'a> {
    /// Execution block context from the canonical FinalChain header.
    pub block: &'a ExecutionBlockContext,
    /// Ordered prefix followed by the requested transaction.
    pub transactions: &'a [ExecutionTransaction],
    /// Canonical receipt success and gas for each supplied transaction.
    pub receipts: &'a [(bool, u64)],
    /// Finalized period's envelope rules.
    pub envelope_rules: EnvelopeRules,
    /// Finalized period's interpreter profile.
    pub profile: ExecutionProfile,
    /// Whether transaction gas fees are credited to the block author.
    pub credit_fees: bool,
    /// Whether to collect call frames or state changes.
    pub kind: ReplayKind,
    /// Checks whether the requester or the replay deadline stopped the work.
    pub keep_running: &'a (dyn Fn() -> bool + Sync),
}

/// Executes against a private state overlay and checks the canonical receipts.
pub fn run_dashboard_replay(
    reader: &impl ConcreteStateRead,
    block_hashes: &impl BlockHashRead,
    native_addresses: &impl NativeAddressClassifier,
    replay: &DashboardReplay<'_>,
) -> Result<(ReplayStatus, Value)> {
    let result = replay_sequence(reader, block_hashes, native_addresses, replay);
    if !(replay.keep_running)() {
        return Ok((ReplayStatus::Cancelled, Value::Null));
    }
    match result {
        Ok(result) => Ok(result),
        Err(error) => match error.downcast::<ReplayStopped>() {
            Ok(ReplayStopped(status)) => Ok((status, Value::Null)),
            Err(error) => Err(error),
        },
    }
}

fn replay_sequence(
    reader: &impl ConcreteStateRead,
    block_hashes: &impl BlockHashRead,
    native_addresses: &impl NativeAddressClassifier,
    replay: &DashboardReplay<'_>,
) -> Result<(ReplayStatus, Value)> {
    preceding_state(reader, replay.block, replay.profile)?;
    ensure!(
        !replay.transactions.is_empty() && replay.transactions.len() == replay.receipts.len(),
        "DASHBOARD_REPLAY_SEQUENCE_SHAPE"
    );
    if replay
        .transactions
        .iter()
        .try_fold(MAX_GAS, |remaining, transaction| {
            remaining.checked_sub(transaction.gas_limit.as_u64())
        })
        .is_none()
    {
        return Err(ReplayStopped(ReplayStatus::Unsupported).into());
    }

    let base = BorrowedCommitted(reader);
    let mut prefix = DashboardState::new(&base);
    let mut observer = DashboardFrames::new(replay.keep_running);
    let target = replay.transactions.len() - 1;
    for index in 0..target {
        let settled = replay_transaction(
            &prefix,
            replay,
            block_hashes,
            native_addresses,
            index,
            &mut observer,
        )?;
        apply_transaction(&mut prefix, replay, settled, index)?;
    }

    match replay.kind {
        ReplayKind::Trace => {
            observer.capture = true;
            replay_transaction(
                &prefix,
                replay,
                block_hashes,
                native_addresses,
                target,
                &mut observer,
            )?;
            observer.finish()
        }
        ReplayKind::State => {
            let mut state = prefix.dashboard_diff_baseline();
            let settled = replay_transaction(
                &state,
                replay,
                block_hashes,
                native_addresses,
                target,
                &mut observer,
            )?;
            apply_transaction(&mut state, replay, settled, target)?;
            state
                .dashboard_diff(replay.keep_running)
                .map_err(state_failure)
        }
    }
}

fn replay_transaction(
    state: &DashboardState<'_, impl ConcreteExecutionRead>,
    replay: &DashboardReplay<'_>,
    block_hashes: &impl BlockHashRead,
    native_addresses: &impl NativeAddressClassifier,
    index: usize,
    observer: &mut DashboardFrames<'_>,
) -> Result<SettledTransaction> {
    let transaction = &replay.transactions[index];
    if !(replay.keep_running)() {
        return Err(ReplayStopped(ReplayStatus::Cancelled).into());
    }
    if transaction
        .receiver
        .is_some_and(|address| native_addresses.is_native_address(replay.block.period, address))
    {
        return Err(ReplayStopped(ReplayStatus::Unsupported).into());
    }
    let mut journal = state.journal(replay.profile.correction_stage());
    let result = execute_traced(
        &mut journal,
        block_hashes,
        native_addresses,
        replay.block,
        transaction,
        replay.envelope_rules,
        replay.profile,
        observer,
    )
    .map_err(execution_failure)?;
    if !(replay.keep_running)() {
        return Err(ReplayStopped(ReplayStatus::Cancelled).into());
    }
    let (success, gas_used) = match &result {
        TransactionExecutionResult::Executed(result) => (
            result.status == CodeExecutionStatus::Success,
            result.gas_used.as_u64(),
        ),
        TransactionExecutionResult::ConsensusFailure(result) => (false, result.gas_used.as_u64()),
    };
    ensure!(
        (success, gas_used) == replay.receipts[index],
        "DASHBOARD_REPLAY_RECEIPT_MISMATCH at index {index}"
    );
    journal
        .settle_transaction()
        .map_err(|error| state_failure(error.into()))
}

fn apply_transaction(
    state: &mut DashboardState<'_, impl ConcreteExecutionRead>,
    replay: &DashboardReplay<'_>,
    settled: SettledTransaction,
    index: usize,
) -> Result<()> {
    state
        .apply(settled, replay.keep_running)
        .map_err(state_failure)?;
    if replay.credit_fees {
        state
            .credit_fee(
                replay.block.author,
                replay.transactions[index].gas_price.value(),
                replay.receipts[index].1,
                replay.profile.correction_stage(),
                replay.keep_running,
            )
            .map_err(state_failure)?;
    }
    Ok(())
}

#[derive(Debug)]
struct ReplayStopped(ReplayStatus);

impl std::fmt::Display for ReplayStopped {
    fn fmt(&self, display: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(display, "dashboard replay: {}", self.0.label())
    }
}

impl std::error::Error for ReplayStopped {}

fn execution_failure(error: ExecutionDriverError) -> anyhow::Error {
    let status = match &error {
        ExecutionDriverError::NativeCallUnavailable { .. }
        | ExecutionDriverError::UnsupportedTransactionKind(_)
        | ExecutionDriverError::TraceStopped => ReplayStatus::Unsupported,
        ExecutionDriverError::Host(HostError::BlockHash(
            BlockHashReadError::HistoryUnavailable(_),
        )) => ReplayStatus::Unavailable,
        ExecutionDriverError::Host(HostError::Journal(error))
        | ExecutionDriverError::Journal(error)
        | ExecutionDriverError::Envelope(EnvelopeError::Journal(error))
            if missing_history(error) =>
        {
            ReplayStatus::Unavailable
        }
        _ => return error.into(),
    };
    ReplayStopped(status).into()
}

fn missing_history(error: &JournalError) -> bool {
    matches!(
        error,
        JournalError::State(
            ConcreteReadError::Pruned(_) | ConcreteReadError::HistoryUnavailable(_)
        )
    )
}

fn state_failure(error: DashboardStateError) -> anyhow::Error {
    let status = match error {
        DashboardStateError::Unsupported => ReplayStatus::Unsupported,
        DashboardStateError::Unavailable => ReplayStatus::Unavailable,
        DashboardStateError::Cancelled => ReplayStatus::Cancelled,
        DashboardStateError::Journal(error) if missing_history(&error) => ReplayStatus::Unavailable,
        DashboardStateError::Journal(error) => return error.into(),
    };
    ReplayStopped(status).into()
}

struct DashboardFrames<'a> {
    keep_running: &'a dyn Fn() -> bool,
    rows: Vec<Value>,
    active: Vec<Option<usize>>,
    omitted: usize,
    revert_bytes: usize,
    truncated: bool,
    capture: bool,
    invalid: bool,
}

impl<'a> DashboardFrames<'a> {
    fn new(keep_running: &'a dyn Fn() -> bool) -> Self {
        Self {
            keep_running,
            rows: Vec::new(),
            active: Vec::new(),
            omitted: 0,
            revert_bytes: 0,
            truncated: false,
            capture: false,
            invalid: false,
        }
    }

    fn finish(mut self) -> Result<(ReplayStatus, Value)> {
        ensure!(
            !self.invalid && self.active.is_empty(),
            "DASHBOARD_REPLAY_FRAME_SEQUENCE"
        );
        if self.rows.is_empty() && self.omitted == 0 {
            self.omitted = 1;
        }
        let status = if self.truncated || self.omitted > 0 {
            ReplayStatus::Truncated
        } else {
            ReplayStatus::Complete
        };
        Ok((
            status,
            json!({"frames": self.rows, "omitted": self.omitted}),
        ))
    }
}

impl ExecutionTraceObserver for DashboardFrames<'_> {
    fn call_frames(&self) -> bool {
        self.capture
    }

    fn opcode_rows(&self) -> bool {
        false
    }

    fn frame_bytes(&self) -> bool {
        false
    }

    fn allow_step(&self, depth: usize, memory_bytes: usize) -> bool {
        depth <= MAX_DEPTH && memory_bytes <= MAX_FRAME_MEMORY && (self.keep_running)()
    }

    fn omit_frame(&mut self) {
        self.omitted += 1;
    }

    fn observe(&mut self, event: TraceEvent) {
        let TraceEvent::FrameEnter(frame) = event else {
            self.invalid = true;
            return;
        };
        if usize::from(frame.depth) != self.active.len() + 1 {
            self.invalid = true;
            return;
        }
        if self.rows.len() >= MAX_FRAMES {
            self.omitted += 1;
            self.active.push(None);
            return;
        }
        let kind = match frame.kind {
            TraceFrameKind::Call => "call",
            TraceFrameKind::CallCode => "callcode",
            TraceFrameKind::DelegateCall => "delegatecall",
            TraceFrameKind::StaticCall => "staticcall",
            TraceFrameKind::Create => "create",
            TraceFrameKind::Create2 => "create2",
        };
        self.active.push(Some(self.rows.len()));
        self.rows.push(json!({
            "depth": frame.depth - 1,
            "kind": kind,
            "caller": hex_data(&frame.caller),
            "target": hex_data(&frame.code_address.unwrap_or(frame.state_address)),
            "context": hex_data(&frame.state_address),
            "value_wei": BigUint::from_bytes_be(&frame.value).to_string(),
            "gas_used": Value::Null,
            "success": Value::Null,
            "revert_data": Value::Null,
            "revert_data_omitted": 0,
        }));
    }

    fn observe_frame_exit(&mut self, frame: TraceFrameExit, output: &[u8]) {
        if usize::from(frame.depth) != self.active.len() || self.active.is_empty() {
            self.invalid = true;
            return;
        }
        let Some(Some(index)) = self.active.pop() else {
            return;
        };
        let Some(gas_used) = frame.supplied_gas.checked_sub(frame.remaining_gas) else {
            self.invalid = true;
            return;
        };
        let row = &mut self.rows[index];
        row["gas_used"] = json!(gas_used.to_string());
        row["success"] = json!(frame.error.is_none());
        if frame.error == Some(CodeExecutionError::Revert) {
            let displayed = output
                .len()
                .min(MAX_REVERT_BYTES_PER_FRAME)
                .min(MAX_REVERT_BYTES_TOTAL - self.revert_bytes);
            self.revert_bytes += displayed;
            self.truncated |= displayed != output.len();
            row["revert_data"] = json!(hex_data(&output[..displayed]));
            row["revert_data_omitted"] = json!(output.len() - displayed);
            if displayed == output.len()
                && let Some(reason) = revert_reason(output)
            {
                row["reason"] = json!(reason);
            }
        }
    }
}

fn hex_data(bytes: &[u8]) -> String {
    const DIGITS: &[u8] = b"0123456789abcdef";
    let mut encoded = String::with_capacity(2 + bytes.len() * 2);
    encoded.push_str("0x");
    for byte in bytes {
        encoded.push(char::from(DIGITS[usize::from(byte >> 4)]));
        encoded.push(char::from(DIGITS[usize::from(byte & 0x0f)]));
    }
    encoded
}

fn revert_reason(output: &[u8]) -> Option<String> {
    let (selector, arguments) = output.split_at_checked(4)?;
    match selector {
        [0x08, 0xc3, 0x79, 0xa0] => {
            let (offset, rest) = arguments.split_at_checked(32)?;
            if small_abi_word(offset)? != 32 {
                return None;
            }
            let (length, message) = rest.split_at_checked(32)?;
            let length = small_abi_word(length)?;
            let (text, padding) = message.split_at_checked(length)?;
            if message.len() != length.next_multiple_of(32) || padding.iter().any(|&byte| byte != 0)
            {
                return None;
            }
            Some(std::str::from_utf8(text).ok()?.to_owned())
        }
        [0x4e, 0x48, 0x7b, 0x71] if arguments.len() == 32 => {
            Some(format!("Panic(0x{:x})", BigUint::from_bytes_be(arguments)))
        }
        _ => None,
    }
}

fn small_abi_word(word: &[u8]) -> Option<usize> {
    if word[..31].iter().all(|&byte| byte == 0) {
        Some(usize::from(word[31]))
    } else {
        None
    }
}

#[cfg(test)]
mod tests;
