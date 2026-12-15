//! Bounded reuse of account leaf encodings during a projection.

use std::hash::BuildHasher;

use super::{
    ConcreteReadError, ProjectionBranches, ProjectionLeaf, TrieSchema, corrupt, keccak256,
};

impl ProjectionBranches {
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
        let key = leaves.hasher().hash_one((compact, value));
        if let Some(leaf) = leaves.get(&key)
            && leaf.bytes[..leaf.compact_len] == *compact
            && leaf.bytes[leaf.compact_len..leaf.value_end] == *value
        {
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
            if leaves.len() >= MAX_LEAVES {
                leaves.clear();
            }
            // An empty suffix denotes a hashed child. A canonical list is never empty.
            let encoded = if canonical.len() < 32 {
                canonical.as_slice()
            } else {
                &[]
            };
            let value_end = compact.len() + value.len();
            let mut bytes = Vec::new();
            if leaves.try_reserve(1).is_ok()
                && bytes.try_reserve_exact(value_end + encoded.len()).is_ok()
            {
                bytes.extend_from_slice(compact);
                bytes.extend_from_slice(value);
                bytes.extend_from_slice(encoded);
                leaves.insert(
                    key,
                    ProjectionLeaf {
                        hash,
                        bytes,
                        compact_len: compact.len(),
                        value_end,
                    },
                );
            }
        }
        Ok(((canonical.len() < 32).then_some(canonical), hash))
    }
}
