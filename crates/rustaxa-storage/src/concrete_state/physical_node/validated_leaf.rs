//! Parsed account leaf fields for one writer. A hit does not prove the
//! selected value, the current root or membership in that root.

use super::ProjectionBranches;

const SLOTS: usize = 256;

pub(super) struct Entry {
    prefix: Vec<u8>,
    raw: Vec<u8>,
    parsed: Parsed,
}

#[derive(Clone, Copy)]
pub(in crate::concrete_state) struct Parsed {
    pub key: [u8; 32],
    compact: [u8; 33],
    len: usize,
    pub hint: [u8; 32],
}

impl Parsed {
    pub fn compact(&self) -> &[u8] {
        &self.compact[..self.len]
    }
}

impl ProjectionBranches {
    // The last hint byte selects a slot. Only full equality permits reuse.
    pub(in crate::concrete_state) fn parsed_leaf(
        &self,
        raw: &[u8],
        prefix: &[u8],
    ) -> Option<Parsed> {
        if raw.len() < 35 {
            return None;
        }
        let entries = self.parsed.borrow();
        let item = entries.get(usize::from(*raw.last()?))?.as_ref()?;
        (item.raw == raw && item.prefix == prefix).then_some(item.parsed)
    }

    pub(super) fn remember_leaf(
        &self,
        raw: &[u8],
        prefix: &[u8],
        key: [u8; 32],
        compact: &[u8],
        hint: [u8; 32],
    ) {
        if raw.len() > 72 {
            return;
        }
        let mut entries = self.parsed.borrow_mut();
        if entries.is_empty() {
            if entries.try_reserve_exact(SLOTS).is_err() {
                return;
            }
            entries.resize_with(SLOTS, || None);
        }
        let mut parsed = Parsed {
            key,
            compact: [0; 33],
            len: compact.len(),
            hint,
        };
        parsed.compact[..compact.len()].copy_from_slice(compact);
        let slot = &mut entries[usize::from(hint[31])];
        let item = slot.get_or_insert_with(|| Entry {
            prefix: Vec::new(),
            raw: Vec::new(),
            parsed,
        });
        item.raw.clear();
        item.raw.extend_from_slice(raw);
        item.prefix.clear();
        item.prefix.extend_from_slice(prefix);
        item.parsed = parsed;
    }
}

#[test]
fn reuse_requires_exact_bytes_and_position() {
    let cache = ProjectionBranches::default();
    let mut row = [3; 68];
    let prefix = [1, 2];
    let key = [9; 32];
    let compact = [0x20; 32];
    cache.remember_leaf(&row, &prefix, key, &compact, [3; 32]);
    let hit = cache.parsed_leaf(&row, &prefix).unwrap();
    assert_eq!(hit.key, key);
    assert_eq!(hit.compact(), compact);
    assert!(cache.parsed_leaf(&row, &[2, 1]).is_none());
    row[0] ^= 1;
    assert!(cache.parsed_leaf(&row, &prefix).is_none());
    cache.remember_leaf(&row, &prefix, key, &compact, [3; 32]);
    row[0] ^= 1;
    assert!(cache.parsed_leaf(&row, &prefix).is_none());
    assert_eq!(cache.parsed.borrow().len(), SLOTS);
}
