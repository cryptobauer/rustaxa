//! Bounded reuse of account proof data in one pinned read view.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

const MAX_CACHED_BRANCHES: usize = 32;
const MAX_CACHED_MEMBERS: usize = 32;
const MAX_CACHED_HASH_REFERENCES: usize = 32;
const MAX_ACCOUNT_PROOF_CACHE_BYTES: usize = 64 * 1024;

#[derive(Default)]
pub(in crate::concrete_state) struct AccountProofCache {
    entries: RefCell<ProofEntries>,
}

#[derive(Default)]
struct ProofEntries {
    branches: HashMap<BranchPosition, Rc<CachedBranch>>,
    members: HashMap<[u8; 32], Vec<u8>>,
    hash_references: Vec<ProvedHashReference>,
    pending_references: Vec<ProvedHashReference>,
    pending_members: Vec<([u8; 32], Vec<u8>)>,
    pending_bytes: usize,
    bytes: usize,
}

#[derive(Eq, Hash, PartialEq)]
pub(super) struct BranchPosition {
    pub(super) prefix: [u8; 64],
    pub(super) length: usize,
    pub(super) depth: usize,
}

pub(super) struct CachedBranch {
    physical: Vec<u8>,
    pub(super) canonical: Vec<u8>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct ProvedHashReference {
    pub(super) prefix: [u8; 64],
    pub(super) length: usize,
    pub(super) child_depth: usize,
    pub(super) hash: [u8; 32],
}

impl AccountProofCache {
    pub(super) fn branch(
        &self,
        position: &BranchPosition,
        physical: &[u8],
    ) -> Option<Rc<CachedBranch>> {
        let entries = self.entries.borrow();
        let branch = entries.branches.get(position)?;
        (branch.physical == physical).then(|| Rc::clone(branch))
    }

    pub(super) fn remember_branch(
        &self,
        position: BranchPosition,
        physical: &[u8],
        canonical: &[u8],
    ) {
        let mut entries = self.entries.borrow_mut();
        let bytes = physical.len().saturating_add(canonical.len());
        if entries.branches.len() < MAX_CACHED_BRANCHES
            && bytes <= MAX_ACCOUNT_PROOF_CACHE_BYTES - entries.bytes
            && !entries.branches.contains_key(&position)
        {
            entries.branches.insert(
                position,
                Rc::new(CachedBranch {
                    physical: physical.to_vec(),
                    canonical: canonical.to_vec(),
                }),
            );
            entries.bytes += bytes;
        }
    }

    pub(super) fn member(&self, path: [u8; 32]) -> Option<Vec<u8>> {
        self.entries.borrow().members.get(&path).cloned()
    }

    pub(super) fn stage_member(&self, path: [u8; 32], value: &[u8]) {
        let mut entries = self.entries.borrow_mut();
        if entries.members.len() + entries.pending_members.len() < MAX_CACHED_MEMBERS
            && value.len() <= MAX_ACCOUNT_PROOF_CACHE_BYTES - entries.bytes
            && !entries.pending_members.iter().any(|(key, _)| *key == path)
        {
            entries.pending_members.push((path, value.to_vec()));
            entries.pending_bytes += value.len();
            entries.bytes += value.len();
        }
    }

    pub(super) fn hash_reference(&self, target: &[u8; 64]) -> Option<ProvedHashReference> {
        self.entries
            .borrow()
            .hash_references
            .iter()
            .filter(|reference| target.starts_with(&reference.prefix[..reference.length]))
            .max_by_key(|reference| reference.child_depth)
            .copied()
    }

    pub(super) fn stage_hash_reference(&self, prefix: &[u8], child_depth: usize, hash: [u8; 32]) {
        let mut entries = self.entries.borrow_mut();
        let bytes = std::mem::size_of::<ProvedHashReference>();
        if entries.hash_references.len() + entries.pending_references.len()
            >= MAX_CACHED_HASH_REFERENCES
            || bytes > MAX_ACCOUNT_PROOF_CACHE_BYTES - entries.bytes
        {
            return;
        }
        let mut reference = ProvedHashReference {
            prefix: [0; 64],
            length: prefix.len(),
            child_depth,
            hash,
        };
        reference.prefix[..prefix.len()].copy_from_slice(prefix);
        if !entries.hash_references.contains(&reference)
            && !entries.pending_references.contains(&reference)
        {
            entries.pending_references.push(reference);
            entries.pending_bytes += bytes;
            entries.bytes += bytes;
        }
    }

    pub(super) fn discard_pending(&self) {
        let mut entries = self.entries.borrow_mut();
        entries.bytes -= entries.pending_bytes;
        entries.pending_bytes = 0;
        entries.pending_members.clear();
        entries.pending_references.clear();
    }

    pub(super) fn finish_proof(&self, verified: bool) {
        let mut entries = self.entries.borrow_mut();
        if verified {
            let ProofEntries {
                members,
                hash_references,
                pending_members,
                pending_references,
                pending_bytes,
                ..
            } = &mut *entries;
            members.extend(pending_members.drain(..));
            hash_references.append(pending_references);
            *pending_bytes = 0;
        } else {
            *entries = ProofEntries::default();
        }
    }
}
