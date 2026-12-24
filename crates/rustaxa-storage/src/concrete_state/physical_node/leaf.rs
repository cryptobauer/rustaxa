//! Bounded reuse of account leaf encodings during a projection.

use super::{
    ConcreteReadError, ProjectionBranches, ProjectionLeaf, TrieSchema, corrupt, keccak256,
};

impl ProjectionBranches {
    #[cfg(test)]
    pub(super) fn leaf_count(&self) -> usize {
        self.leaves.borrow().iter().flatten().count()
    }

    // Only children shorter than 32 bytes need the original list. A full
    // digest is still required to authenticate a hint even for a short list.
    // The caller must still select the current value and check any physical
    // hint. Matching these bytes says nothing about membership in a root.
    pub(in crate::concrete_state) fn account_leaf(
        &self,
        compact: &[u8],
        value: &[u8],
    ) -> Result<(Option<Vec<u8>>, [u8; 32]), ConcreteReadError> {
        const MAX_LEAVES: usize = 512;
        const MAX_BYTES: usize = 256;
        if compact.len() > 33 || value.len() > MAX_BYTES {
            let canonical = TrieSchema::Account.canonical_leaf(compact, value)?;
            let hash = keccak256(&canonical);
            return Ok(((canonical.len() < 32).then_some(canonical), hash));
        }
        let mut leaves = self.leaves.borrow_mut();
        if leaves.is_empty() {
            if leaves.try_reserve_exact(MAX_LEAVES).is_err() {
                let canonical = TrieSchema::Account.canonical_leaf(compact, value)?;
                let hash = keccak256(&canonical);
                return Ok(((canonical.len() < 32).then_some(canonical), hash));
            }
            leaves.resize_with(MAX_LEAVES, || None);
        }
        // Only the full path and value authorize a hit. Limit probing even
        // when many keys share a suffix. Replace the first older value of this path
        // when all eight positions are occupied.
        let suffix = compact.last_chunk::<2>().copied().unwrap_or_default();
        let index = usize::from(u16::from_be_bytes(suffix)) % MAX_LEAVES;
        let mut replace = None;
        for offset in 0..8 {
            let slot = (index + offset) % MAX_LEAVES;
            let Some(leaf) = &leaves[slot] else {
                replace = Some(slot);
                break;
            };
            if leaf.bytes[..leaf.compact_len] != *compact {
                continue;
            }
            if leaf.bytes[leaf.compact_len..leaf.value_end] != *value {
                replace.get_or_insert(slot);
                continue;
            }
            let encoded = &leaf.bytes[leaf.value_end..];
            if encoded.is_empty() {
                return Ok((None, leaf.hash));
            }
            let mut canonical = Vec::new();
            canonical
                .try_reserve_exact(encoded.len())
                .map_err(|_| corrupt("canonical allocation failed"))?;
            canonical.extend_from_slice(encoded);
            return Ok((Some(canonical), leaf.hash));
        }
        let canonical = TrieSchema::Account.canonical_leaf(compact, value)?;
        let hash = keccak256(&canonical);
        if canonical.len() <= MAX_BYTES {
            // An empty suffix denotes a hashed child. A canonical list is never empty.
            let encoded = if canonical.len() < 32 {
                canonical.as_slice()
            } else {
                &[]
            };
            let value_end = compact.len() + value.len();
            let replace = replace.unwrap_or(index);
            let mut bytes = leaves[replace].take().map_or_else(Vec::new, |e| e.bytes);
            bytes.clear();
            if bytes.try_reserve_exact(value_end + encoded.len()).is_ok() {
                bytes.extend_from_slice(compact);
                bytes.extend_from_slice(value);
                bytes.extend_from_slice(encoded);
                leaves[replace] = Some(ProjectionLeaf {
                    hash,
                    bytes,
                    compact_len: compact.len(),
                    value_end,
                });
            }
        }
        Ok(((canonical.len() < 32).then_some(canonical), hash))
    }
}

#[test]
fn collisions_and_eviction_preserve_leaf_validation() {
    let cache = ProjectionBranches::default();
    let value = hex::decode("c9018200028200030480").unwrap();
    let changed = hex::decode("c9028200028200030480").unwrap();
    let check = |path: &[u8], bytes: &[u8]| {
        let expected = TrieSchema::Account
            .canonical_leaf(path, bytes)
            .map(|encoded| {
                let hash = keccak256(&encoded);
                ((encoded.len() < 32).then_some(encoded), hash)
            });
        assert_eq!(cache.account_leaf(path, bytes), expected);
    };
    for first in (0..10).chain([0, 7, 9]) {
        let path = [0x20, first, 0xff, 0xff];
        check(&path, &value);
        check(&path, &changed);
        check(&path, &[0xff]);
        check(&path, &value);
    }
    assert_eq!(cache.leaf_count(), 8);
    let same = ProjectionBranches::default();
    let path = [0x20, 0, 0];
    for n in 1..=9 {
        let mut row = value.clone();
        row[1] = n;
        same.account_leaf(&path, &row).unwrap();
        if n == 9 {
            let slots = same.leaves.borrow();
            let first = slots[0].as_ref().unwrap();
            assert_eq!(
                &first.bytes[first.compact_len..first.value_end],
                row.as_slice()
            );
        }
    }
    assert_eq!(same.leaf_count(), 8);
    check(&[0x20], &value);
    check(&[0x20], &[0; 257]);
}
