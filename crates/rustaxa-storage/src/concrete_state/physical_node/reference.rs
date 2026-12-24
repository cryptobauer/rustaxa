//! Canonical bytes or the digest of a node that cannot be embedded.

use super::super::witness_rlp::Part;
use super::{Cow, ProjectionBranches, keccak256};

pub(in crate::concrete_state) enum Canonical<'a> {
    Raw(Cow<'a, [u8]>),
    Hash([u8; 32]),
}

impl From<Vec<u8>> for Canonical<'_> {
    fn from(bytes: Vec<u8>) -> Self {
        Self::Raw(Cow::Owned(bytes))
    }
}

impl Canonical<'_> {
    pub(in crate::concrete_state) fn matches_hash(
        &self,
        expected: &[u8; 32],
        projection: Option<&ProjectionBranches>,
        hash: impl FnOnce(&[u8]) -> [u8; 32],
    ) -> bool {
        match self {
            Self::Hash(digest) => digest == expected,
            Self::Raw(bytes) => {
                // The caller has already reconstructed the canonical node with
                // current sibling values. Only an exact match saves the hash.
                if let Some(cache) = projection
                    && cache
                        .encoded
                        .borrow()
                        .get(expected)
                        .is_some_and(|prior| prior.as_slice() == bytes.as_ref())
                {
                    #[cfg(test)]
                    cache.digest_hits.set(cache.digest_hits.get() + 1);
                    return true;
                }
                if let Some(cache) = projection
                    && bytes.len() <= 532
                {
                    let slot = usize::from(expected[0] & 127);
                    if cache
                        .verified
                        .borrow()
                        .get(slot)
                        .and_then(Option::as_ref)
                        .is_some_and(|row| row.digest == *expected && row.bytes == bytes.as_ref())
                    {
                        return true;
                    }
                    if hash(bytes) != *expected {
                        return false;
                    }
                    cache.remember_verified(slot, *expected, bytes);
                    return true;
                }
                hash(bytes) == *expected
            }
        }
    }

    pub(super) fn part(&self) -> Part<'_> {
        match self {
            Self::Raw(bytes) => Part::Raw(bytes),
            Self::Hash(hash) => Part::Data(hash),
        }
    }
    pub(super) fn matches(&self, field: &[u8]) -> bool {
        match self {
            Self::Raw(bytes) => bytes.as_ref() == field,
            Self::Hash(hash) => field.strip_prefix(&[0xa0]) == Some(hash.as_slice()),
        }
    }
}

impl ProjectionBranches {
    pub(in crate::concrete_state) fn hash_branch(&self, canonical: Vec<u8>) -> [u8; 32] {
        let hash = keccak256(&canonical);
        // Retain only the last group of writer preimages. A branch has at
        // most 16 hash fields, an empty value and a three-byte list header.
        if canonical.capacity() <= 16 * 33 + 1 + 3 {
            let mut encoded = self.encoded.borrow_mut();
            if encoded.len() >= 32 {
                encoded.clear();
            }
            if encoded.try_reserve(1).is_ok() {
                encoded.insert(hash, canonical);
            }
        }
        hash
    }
}

// Unlike the writer preimages, these bytes come from successful read-side
// verification. The slot selects a candidate only. Every lookup compares the
// complete current reconstruction after resolving the current sibling values.
pub(super) struct VerifiedBytes {
    digest: [u8; 32],
    bytes: Vec<u8>,
}

impl ProjectionBranches {
    fn remember_verified(&self, slot: usize, digest: [u8; 32], bytes: &[u8]) {
        let mut slots = self.verified.borrow_mut();
        if slots.is_empty() {
            if slots.try_reserve_exact(128).is_err() {
                return;
            }
            slots.resize_with(128, || None);
        }
        let row = slots[slot].get_or_insert_with(|| VerifiedBytes {
            digest,
            bytes: Vec::new(),
        });
        row.bytes.clear();
        if row.bytes.try_reserve_exact(bytes.len()).is_err() {
            slots[slot] = None;
            return;
        }
        row.bytes.extend_from_slice(bytes);
        row.digest = digest;
    }
}
