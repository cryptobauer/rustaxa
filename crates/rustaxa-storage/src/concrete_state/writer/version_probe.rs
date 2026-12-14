//! Reuse small durable account values inside a single preparation.

use std::cell::RefCell;

#[derive(Default)]
pub(super) struct VersionProbe {
    rows: RefCell<[Option<Row>; 16]>,
}

struct Row {
    prefix: [u8; 32],
    bytes: [u8; 64],
    length: usize,
}

impl VersionProbe {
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
        let rows = self.rows.borrow();
        let row = rows[Self::slot(&rows, prefix)].as_ref()?;
        (row.prefix == *prefix).then(|| row.bytes[..row.length].to_vec())
    }

    pub(super) fn remember(&self, prefix: [u8; 32], value: &[u8]) {
        let mut bytes = [0; 64];
        if value.len() <= bytes.len() {
            bytes[..value.len()].copy_from_slice(value);
            let mut rows = self.rows.borrow_mut();
            let slot = Self::slot(&rows, &prefix);
            rows[slot] = Some(Row {
                prefix,
                bytes,
                length: value.len(),
            });
        }
    }
}
