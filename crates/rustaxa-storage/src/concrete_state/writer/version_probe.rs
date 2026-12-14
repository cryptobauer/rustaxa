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
    fn index(prefix: &[u8; 32]) -> usize {
        usize::from(prefix[0] & 15)
    }

    pub(super) fn get(&self, prefix: &[u8; 32]) -> Option<Vec<u8>> {
        let rows = self.rows.borrow();
        let row = rows[Self::index(prefix)].as_ref()?;
        (row.prefix == *prefix).then(|| row.bytes[..row.length].to_vec())
    }

    pub(super) fn remember(&self, prefix: [u8; 32], value: &[u8]) {
        let mut bytes = [0; 64];
        if value.len() <= bytes.len() {
            bytes[..value.len()].copy_from_slice(value);
            self.rows.borrow_mut()[Self::index(&prefix)] = Some(Row {
                prefix,
                bytes,
                length: value.len(),
            });
        }
    }
}
