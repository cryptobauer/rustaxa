//! Bounded capture of journal and interpreter observations for duration diagnostics.

use super::{JournalAccount, JournalAddress, JournalCheckpoint};
use crate::contracts::ExecutionLog;
use num_bigint::{BigInt, BigUint};
use rustaxa_types::concrete_state::ConcreteStorageKey;

/// One bounded observation of an actual ordinary journal mutation or restore.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DurationJournalEvent {
    /// Event name used by the duration trace.
    pub kind: &'static str,
    /// Account address, or zero for events that describe no account.
    pub address: JournalAddress,
    /// Event-specific key bytes.
    pub key: Vec<u8>,
    /// Event-specific value bytes.
    pub value: Vec<u8>,
}
struct DurationJournalCapture {
    events: Vec<DurationJournalEvent>,
    charge: usize,
    cap: usize,
    overflow: bool,
}
thread_local! {
    static DURATION_JOURNAL_CAPTURE: std::cell::RefCell<Option<DurationJournalCapture>> = const { std::cell::RefCell::new(None) };
}
/// Arms one synchronous owner observation with a finite charge cap.
pub fn duration_journal_arm(cap: usize) -> Result<(), &'static str> {
    if cap == 0 {
        return Err("zero journal capture cap");
    }
    DURATION_JOURNAL_CAPTURE.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.is_some() {
            return Err("journal capture already armed");
        }
        *slot = Some(DurationJournalCapture {
            events: Vec::new(),
            charge: 0,
            cap,
            overflow: false,
        });
        Ok(())
    })
}
/// Takes complete observations; overflow and missing ownership fail closed.
pub fn duration_journal_take() -> Result<Vec<DurationJournalEvent>, &'static str> {
    DURATION_JOURNAL_CAPTURE.with(|cell| {
        let capture = cell
            .borrow_mut()
            .take()
            .ok_or("journal capture not armed")?;
        if capture.overflow {
            return Err("journal capture cap exceeded");
        }
        Ok(capture.events)
    })
}
pub(super) fn duration_journal_event(
    kind: &'static str,
    address: JournalAddress,
    key: &[u8],
    value: &[u8],
) {
    DURATION_JOURNAL_CAPTURE.with(|cell| {
        if let Some(capture) = cell.borrow_mut().as_mut() {
            let Some(charge) = key
                .len()
                .checked_add(value.len())
                .and_then(|n| n.checked_add(256))
                .and_then(|n| n.checked_add(capture.charge))
            else {
                capture.overflow = true;
                return;
            };
            if charge > capture.cap {
                capture.overflow = true;
                return;
            }
            if capture.events.try_reserve_exact(1).is_err() {
                capture.overflow = true;
                return;
            }
            let unused = capture
                .events
                .capacity()
                .saturating_sub(capture.events.len().saturating_add(1));
            let Some(peak) = unused
                .checked_mul(std::mem::size_of::<DurationJournalEvent>())
                .and_then(|n| charge.checked_add(n))
            else {
                capture.overflow = true;
                return;
            };
            if peak > capture.cap {
                capture.overflow = true;
                return;
            }
            capture.charge = charge;
            capture.events.push(DurationJournalEvent {
                kind,
                address,
                key: key.to_vec(),
                value: value.to_vec(),
            });
        }
    });
}
/// Reports whether a bounded duration observation is active on this thread.
pub fn duration_journal_is_armed() -> bool {
    DURATION_JOURNAL_CAPTURE.with(|cell| cell.borrow().is_some())
}

/// Records the start or end of the reward phase for a period.
pub fn duration_journal_reward_boundary(begin: bool, period: u64) {
    duration_journal_event(
        if begin {
            "reward_stage_begin"
        } else {
            "reward_stage_end"
        },
        [0; 20],
        &period.to_be_bytes(),
        &[],
    );
}
/// Records one native staging observation while duration capture is armed.
pub fn duration_journal_stage_event(
    kind: &'static str,
    address: JournalAddress,
    key: &[u8],
    value: &[u8],
) {
    assert!(matches!(
        kind,
        "reward_disabled"
            | "reward_phase"
            | "reward_map"
            | "reward_fee_source"
            | "reward_validator_exists"
            | "prepare_begin"
            | "prepare_end"
            | "invoke_begin"
            | "invoke_end"
            | "stage_account_read"
            | "stage_account_probe"
            | "stage_account_write"
            | "stage_raw_read"
            | "stage_raw_probe"
            | "stage_raw_write"
            | "slashing_delayed_list"
            | "slashing_current_get"
    ));
    duration_journal_event(kind, address, key, value);
}
/// Records an exact delta supplied to one unpublished observer phase.
pub fn duration_journal_plan_event(
    kind: &'static str,
    address: JournalAddress,
    key: &[u8],
    value: &[u8],
) {
    assert!(matches!(
        kind,
        "source_account"
            | "source_storage"
            | "source_code"
            | "plan_begin"
            | "plan_end"
            | "plan_account"
            | "plan_storage"
            | "plan_code"
            | "prepared_plan_account"
            | "prepared_storage"
            | "prepared_code"
    ));
    duration_journal_event(kind, address, key, value);
}
pub(crate) fn duration_journal_read_role(begin: bool, role: u8, address: JournalAddress) {
    duration_journal_event(
        if begin {
            "read_role_begin"
        } else {
            "read_role_end"
        },
        address,
        &[role],
        &[],
    );
}

pub(crate) fn duration_journal_ordinary_metadata(
    kind: &'static str,
    sender: JournalAddress,
    target: JournalAddress,
    amount: &BigUint,
) {
    if !duration_journal_is_armed() {
        return;
    }
    let mut key = 0_u64.to_be_bytes().to_vec();
    key.push(0xf1);
    key.extend_from_slice(&target);
    key.extend_from_slice(&target);
    let mut value = sender.to_vec();
    value.extend_from_slice(amount.to_string().as_bytes());
    duration_journal_event(kind, target, &key, &value);
}

pub(crate) fn duration_journal_admission_terminal(sender: JournalAddress, reason: u8) {
    duration_journal_event("admission_terminal", sender, &[reason], &[]);
}

pub(crate) struct DurationTransferDecisionObservation<'a> {
    pub depth: u64,
    pub opcode: u8,
    pub sender: JournalAddress,
    pub target: JournalAddress,
    pub state_target: JournalAddress,
    pub amount: &'a BigUint,
    pub balance: Option<&'a BigInt>,
    pub checked: bool,
    pub allowed: bool,
}

pub(crate) fn duration_journal_transfer_decision(
    observation: DurationTransferDecisionObservation<'_>,
) {
    if !duration_journal_is_armed() {
        return;
    }
    let mut key = observation.depth.to_be_bytes().to_vec();
    key.push(observation.opcode);
    key.extend_from_slice(&observation.target);
    key.extend_from_slice(&observation.state_target);
    let value = format!(
        "{}|{}|{}|{}",
        observation.amount,
        observation.checked,
        observation
            .balance
            .map_or_else(|| "-".to_owned(), ToString::to_string),
        observation.allowed
    );
    duration_journal_event(
        "transfer_decision",
        observation.sender,
        &key,
        value.as_bytes(),
    );
}

/// Records a validated unpublished observer phase boundary.
pub fn duration_journal_prepared_stage(begin: bool, root: [u8; 32]) {
    duration_journal_event(
        if begin {
            "prepared_begin"
        } else {
            "prepared_end"
        },
        [0; 20],
        &root,
        &[],
    );
}
/// Records one exact account row emitted by the unpublished observer phase.
pub fn duration_journal_prepared_account(
    address: JournalAddress,
    root: [u8; 32],
    class: u8,
    row: &[u8],
) {
    if !duration_journal_is_armed() {
        return;
    }
    let mut value = vec![class];
    value.extend_from_slice(row);
    duration_journal_event("prepared_account", address, &root, &value);
}
pub(crate) fn duration_journal_no_refund(checkpoint: JournalCheckpoint, success: bool, reason: u8) {
    duration_journal_event(
        "no_refund_frame",
        [0; 20],
        &checkpoint.0.to_be_bytes(),
        &[u8::from(success), reason],
    );
}
pub(crate) fn duration_journal_refund_root(checkpoint: JournalCheckpoint, delta: i64) {
    duration_journal_event(
        "root_refund",
        [0; 20],
        &checkpoint.0.to_be_bytes(),
        &delta.to_be_bytes(),
    );
}
pub(crate) fn duration_journal_refund_frame(
    begin: bool,
    depth: usize,
    checkpoint: JournalCheckpoint,
    parent_before: i64,
    child: i64,
    parent_after: i64,
    success: bool,
) {
    if !duration_journal_is_armed() {
        return;
    }
    let mut key = (depth as u64).to_be_bytes().to_vec();
    key.extend_from_slice(&checkpoint.0.to_be_bytes());
    let mut value = parent_before.to_be_bytes().to_vec();
    value.extend_from_slice(&child.to_be_bytes());
    value.extend_from_slice(&parent_after.to_be_bytes());
    value.push(u8::from(success));
    duration_journal_event(
        if begin { "frame_begin" } else { "frame_end" },
        [0; 20],
        &key,
        &value,
    );
}
pub(crate) fn duration_journal_storage_consumer(
    original: bool,
    address: JournalAddress,
    key: ConcreteStorageKey,
    value: &BigUint,
) {
    duration_journal_storage_event(
        if original {
            "consume_storage_original"
        } else {
            "consume_storage_current"
        },
        address,
        key,
        value,
    );
}
pub(super) fn duration_journal_storage_event(
    kind: &'static str,
    address: JournalAddress,
    key: ConcreteStorageKey,
    value: &BigUint,
) {
    if !duration_journal_is_armed() {
        return;
    }
    let key_bytes = key
        .0
        .iter()
        .position(|byte| *byte != 0)
        .map_or(&key.0[32..], |first| &key.0[first..]);
    let bytes = if *value == BigUint::default() {
        Vec::new()
    } else {
        value.to_bytes_be()
    };
    duration_journal_event(kind, address, key_bytes, &bytes);
}
pub(crate) fn duration_journal_consumer(begin: bool, depth: usize, pc: u64, opcode: u8) {
    if !duration_journal_is_armed() {
        return;
    }
    let mut key = (depth as u64).to_be_bytes().to_vec();
    key.extend_from_slice(&pc.to_be_bytes());
    key.push(opcode);
    duration_journal_event(
        if begin {
            "consumer_begin"
        } else {
            "consumer_end"
        },
        [0; 20],
        &key,
        &[],
    );
}
pub(crate) fn duration_journal_refund_opcode(
    depth: usize,
    pc: u64,
    opcode: u8,
    before: i64,
    after: i64,
    step_ok: bool,
) {
    if !duration_journal_is_armed() {
        return;
    }
    let mut key = (depth as u64).to_be_bytes().to_vec();
    key.extend_from_slice(&pc.to_be_bytes());
    key.push(opcode);
    let mut value = before.to_be_bytes().to_vec();
    value.extend_from_slice(&after.to_be_bytes());
    value.push(u8::from(step_ok));
    duration_journal_event("refund_opcode", [0; 20], &key, &value);
}
pub(super) fn duration_journal_log_event(kind: &'static str, index: usize, log: &ExecutionLog) {
    if !duration_journal_is_armed() {
        return;
    }
    let mut out = (log.topics.len() as u32).to_be_bytes().to_vec();
    for topic in &log.topics {
        out.extend_from_slice(topic);
    }
    out.extend_from_slice(&log.data);
    duration_journal_event(kind, log.address, &(index as u64).to_be_bytes(), &out);
}
pub(super) fn duration_journal_signed(value: &BigInt) -> Vec<u8> {
    let (sign, bytes) = value.to_bytes_be();
    let mut out = vec![match sign {
        num_bigint::Sign::Minus => 0,
        num_bigint::Sign::NoSign => 1,
        num_bigint::Sign::Plus => 2,
    }];
    if sign != num_bigint::Sign::NoSign {
        out.extend(bytes);
    }
    out
}

pub(super) fn duration_journal_account_event(
    kind: &'static str,
    address: JournalAddress,
    account: &JournalAccount,
) {
    if !duration_journal_is_armed() {
        return;
    }
    if !account.exists {
        duration_journal_event(kind, address, &[], &[0]);
        return;
    }
    let mut out = vec![1];
    fn append_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
        out.extend_from_slice(&(bytes.len() as u64).to_be_bytes());
        out.extend_from_slice(bytes);
    }
    append_bytes(&mut out, &account.nonce.to_bytes());
    append_bytes(&mut out, &duration_journal_signed(account.balance.value()));
    out.extend_from_slice(&account.code_size.to_be_bytes());
    for value in [account.code_hash, account.storage_root] {
        match value {
            Some(bytes) => {
                out.push(1);
                out.extend_from_slice(&bytes);
            }
            None => out.push(0),
        }
    }
    out.push(u8::from(account.suicided));
    duration_journal_event(kind, address, &[], &out);
}
