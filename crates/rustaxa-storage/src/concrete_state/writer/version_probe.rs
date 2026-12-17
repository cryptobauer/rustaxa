//! Reuse small durable account values for a fixed predecessor search.

use std::cell::RefCell;

#[derive(Default)]
pub(super) struct VersionProbe {
    rows: RefCell<[Option<Row>; 16]>,
    extra: Vec<RefCell<[Option<Row>; 16]>>,
}

struct Row {
    prefix: [u8; 32],
    bytes: [u8; 64],
    length: usize,
}

impl VersionProbe {
    pub(super) fn for_accounts(count: usize) -> Self {
        let mut probe = Self::default();
        // Only large preparations need more than one set. Bound the
        // additional space independently of the number of changed accounts.
        if count > 16 {
            probe.extra.resize_with(15, Default::default);
        }
        probe
    }
    fn set(&self, prefix: &[u8; 32]) -> &RefCell<[Option<Row>; 16]> {
        self.extra
            .get(usize::from(prefix[1] & 15))
            .unwrap_or(&self.rows)
    }

    // Siblings can share prefix nibbles. Probe all 16 slots before
    // evicting a value that another proof in this preparation can use.
    fn slot(rows: &[Option<Row>; 16], prefix: &[u8; 32]) -> usize {
        let first = usize::from(prefix[0] & 15);
        (0..16)
            .map(|offset| (first + offset) & 15)
            .find(|&i| rows[i].as_ref().is_none_or(|entry| entry.prefix == *prefix))
            .unwrap_or(first)
    }

    pub(super) fn get(&self, prefix: &[u8; 32]) -> Option<Vec<u8>> {
        let rows = self.set(prefix).borrow();
        let row = rows[Self::slot(&rows, prefix)].as_ref()?;
        (row.prefix == *prefix).then(|| row.bytes[..row.length].to_vec())
    }

    pub(super) fn remember(&self, prefix: [u8; 32], value: &[u8]) {
        let mut bytes = [0; 64];
        if value.len() <= bytes.len() {
            bytes[..value.len()].copy_from_slice(value);
            let mut rows = self.set(&prefix).borrow_mut();
            let slot = Self::slot(&rows, &prefix);
            rows[slot] = Some(Row {
                prefix,
                bytes,
                length: value.len(),
            });
        }
    }
}

// Only an isolated transition owns this probe. It borrows the lifecycle,
// so the owner cannot publish, reopen or change the database during a read.
// A write through another handle invalidates the entire set permanently.
pub(super) struct TransitionVersions {
    prior: super::ConcreteStateIdentity,
    sequence: u64,
    accounts: VersionProbe,
}

impl TransitionVersions {
    pub(super) fn new(writer: &super::ConcreteStateWriter) -> Self {
        Self {
            prior: writer.prior,
            sequence: writer.db.latest_sequence_number(),
            accounts: VersionProbe::for_accounts(256),
        }
    }

    pub(super) fn accounts(&self, writer: &super::ConcreteStateWriter) -> Option<&VersionProbe> {
        (self.prior == writer.prior && self.sequence == writer.db.latest_sequence_number())
            .then_some(&self.accounts)
    }
}
