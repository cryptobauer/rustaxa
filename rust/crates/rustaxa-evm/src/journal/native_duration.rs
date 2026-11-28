//! Encoding and capture of native execution observations for duration diagnostics.

use super::JournalAddress;
use super::duration::{duration_journal_event, duration_journal_is_armed};
use crate::contracts::{NativeOrdinaryAccountMutation, NativeRawOperation};
use num_bigint::BigInt;
use rustaxa_types::concrete_state::ConcreteRead;

fn duration_native_field(out: &mut Vec<u8>, value: &[u8]) {
    out.extend_from_slice(&(value.len() as u64).to_be_bytes());
    out.extend_from_slice(value);
}
fn duration_native_signed(out: &mut Vec<u8>, value: &BigInt) {
    let (sign, magnitude) = value.to_bytes_be();
    out.push(match sign {
        num_bigint::Sign::Minus => 0,
        num_bigint::Sign::NoSign => 1,
        num_bigint::Sign::Plus => 2,
    });
    duration_native_field(
        out,
        if sign == num_bigint::Sign::NoSign {
            &[]
        } else {
            &magnitude
        },
    );
}
pub(crate) fn duration_native_insufficient_gas() {
    duration_journal_event("outcome_insufficient_gas", [0; 20], &[], &[]);
}
pub(crate) fn duration_native_outcome_status(
    invocation: &crate::contracts::NativeInvocation,
    status: &crate::contracts::NativeStatus,
) {
    if !duration_journal_is_armed() {
        return;
    }
    let tag = match status {
        crate::contracts::NativeStatus::Success => 0,
        crate::contracts::NativeStatus::ContractFailure(_) => 1,
    };
    duration_journal_event(
        "outcome_status",
        [0; 20],
        &duration_native_identity(invocation),
        &[1, tag],
    );
}

/// Marks the limits of one native outcome record.
pub fn duration_native_outcome_boundary(begin: bool) {
    duration_journal_event(
        if begin {
            "outcome_begin"
        } else {
            "outcome_end"
        },
        [0; 20],
        &[],
        &[],
    );
}
fn duration_native_account_encoding(
    mutation: &NativeOrdinaryAccountMutation,
) -> (JournalAddress, Vec<u8>) {
    let mut value = Vec::new();
    let address = match mutation {
        NativeOrdinaryAccountMutation::Nonce {
            address,
            expected_exists,
            expected,
            replacement,
        } => {
            value.extend([0, u8::from(*expected_exists)]);
            duration_native_field(&mut value, &expected.to_bytes());
            duration_native_field(&mut value, &replacement.to_bytes());
            *address
        }
        NativeOrdinaryAccountMutation::EnsureExists {
            address,
            expected_exists,
        } => {
            value.extend([1, u8::from(*expected_exists)]);
            *address
        }
        NativeOrdinaryAccountMutation::Touch {
            address,
            expected_exists,
        } => {
            value.extend([2, u8::from(*expected_exists)]);
            *address
        }
        NativeOrdinaryAccountMutation::Balance {
            address,
            expected_exists,
            expected,
            replacement,
        } => {
            value.extend([3, u8::from(*expected_exists)]);
            duration_native_signed(&mut value, expected.value());
            duration_native_signed(&mut value, replacement.value());
            *address
        }
    };
    (address, value)
}

/// Records an exact native account outcome or successful application.
pub fn duration_native_account_event(kind: &'static str, mutation: &NativeOrdinaryAccountMutation) {
    if !duration_journal_is_armed() {
        return;
    }
    let (address, value) = duration_native_account_encoding(mutation);
    duration_journal_event(kind, address, &[], &value);
}

fn duration_native_raw_encoding(mutation: &crate::contracts::NativeRawMutation) -> Vec<u8> {
    let mut value = Vec::new();
    match &mutation.expected {
        ConcreteRead::Absent => value.push(0),
        ConcreteRead::Tombstone => value.push(1),
        ConcreteRead::Present(v) => {
            value.push(2);
            duration_native_field(&mut value, v);
        }
    }
    match &mutation.operation {
        NativeRawOperation::Delete => value.push(0),
        NativeRawOperation::Put(v) => {
            value.push(1);
            duration_native_field(&mut value, v.as_bytes());
        }
    }
    value
}

/// Records an exact native raw outcome or successful application.
pub fn duration_native_raw_event(
    kind: &'static str,
    mutation: &crate::contracts::NativeRawMutation,
) {
    if !duration_journal_is_armed() {
        return;
    }
    let value = duration_native_raw_encoding(mutation);
    duration_journal_event(kind, mutation.address, &mutation.key.0, &value);
}

fn duration_native_application_header(
    invocation: &crate::contracts::NativeInvocation,
    ordinal: u64,
) -> Vec<u8> {
    let mut value = vec![1];
    value.extend_from_slice(&duration_native_identity(invocation));
    value.extend_from_slice(&ordinal.to_be_bytes());
    value
}

/// Records the boundary of one actual native account application.
/// The native invocation and vector position identify the operation. The end
/// record is emitted only after its successful applied-account record.
pub(crate) fn duration_native_apply_account_event(
    begin: bool,
    invocation: &crate::contracts::NativeInvocation,
    ordinal: u64,
    mutation: &NativeOrdinaryAccountMutation,
) {
    if !duration_journal_is_armed() {
        return;
    }
    let (address, body) = duration_native_account_encoding(mutation);
    let mut value = duration_native_application_header(invocation, ordinal);
    value.extend_from_slice(&body);
    duration_journal_event(
        if begin {
            "native_apply_account_begin"
        } else {
            "native_apply_account_end"
        },
        address,
        &[],
        &value,
    );
}

/// Records the boundary of one actual native raw application.
/// Begin precedes the expected-value read. End follows the successful raw write
/// and applied-raw record; failed operations retain only their partial trace.
pub(crate) fn duration_native_apply_raw_event(
    begin: bool,
    invocation: &crate::contracts::NativeInvocation,
    ordinal: u64,
    mutation: &crate::contracts::NativeRawMutation,
) {
    if !duration_journal_is_armed() {
        return;
    }
    let body = duration_native_raw_encoding(mutation);
    let mut value = duration_native_application_header(invocation, ordinal);
    value.extend_from_slice(&body);
    duration_journal_event(
        if begin {
            "native_apply_raw_begin"
        } else {
            "native_apply_raw_end"
        },
        mutation.address,
        &mutation.key.0,
        &value,
    );
}

/// Marks the actual terminal rewards operation for duration observation.
pub(crate) struct DurationNativeScope {
    key: Vec<u8>,
}
impl Drop for DurationNativeScope {
    fn drop(&mut self) {
        duration_journal_event("native_end", [0; 20], &self.key, &[]);
    }
}
fn duration_native_identity(invocation: &crate::contracts::NativeInvocation) -> Vec<u8> {
    let mut key = u64::from(invocation.id.transaction.as_u32())
        .to_be_bytes()
        .to_vec();
    key.extend_from_slice(&invocation.id.sequence.to_be_bytes());
    key.extend_from_slice(&invocation.depth.to_be_bytes());
    key
}
pub(crate) fn duration_journal_native_scope(
    invocation: &crate::contracts::NativeInvocation,
) -> DurationNativeScope {
    let key = duration_native_identity(invocation);
    duration_journal_event("native_begin", [0; 20], &key, &[]);
    DurationNativeScope { key }
}
