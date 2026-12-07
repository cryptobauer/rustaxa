//! Verification of one key path through the chain's persisted trie-node encoding.
//!
//! The database stores 16-child branches and may replace a leaf's physical value with
//! a hash hint. Verification reconstructs the canonical 17-child/hash-value
//! encoding along one requested path and authenticates it against the pinned
//! root. Hashed sibling subtrees remain unopened; embedded siblings are decoded
//! because their canonical bytes contribute directly to an ancestor hash.

#![deny(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss
)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use rlp::{Rlp, RlpStream};
use rustaxa_types::FinalChainBlockNumber;
use rustaxa_types::concrete_state::{ConcreteReadError, ConcreteStateIdentity};

use super::codec::{account_commitment_rlp, corrupt, keccak256};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum InventoryResource {
    Nodes,
    Leaves,
    ValueBytes,
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum InventoryError {
    Read(ConcreteReadError),
    LimitExceeded {
        resource: InventoryResource,
        limit: u64,
        required: u64,
    },
}

impl From<ConcreteReadError> for InventoryError {
    fn from(error: ConcreteReadError) -> Self {
        Self::Read(error)
    }
}

#[derive(Clone, Copy)]
pub(crate) struct InventoryLimits {
    pub(crate) max_nodes: u64,
    pub(crate) max_leaves: u64,
    pub(crate) max_value_bytes: u64,
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) struct Inventory {
    pub(crate) nodes_visited: u64,
    pub(crate) value_bytes: u64,
    pub(crate) entries: Vec<([u8; 32], Vec<u8>)>,
}

#[derive(Clone, Copy)]
pub(crate) enum TrieSchema {
    Account,
    Storage,
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum PathProof {
    Member(Vec<u8>),
    NonMember,
}

pub(crate) struct SelectedVersion {
    pub(crate) value: Vec<u8>,
}

pub(crate) trait PhysicalTrieStore {
    fn identity(&self) -> ConcreteStateIdentity;
    fn node(&self, column: &str, hash: [u8; 32]) -> Result<Option<Vec<u8>>, ConcreteReadError>;
    fn value(
        &self,
        column: &str,
        prefix: [u8; 32],
        period: FinalChainBlockNumber,
    ) -> Result<Option<SelectedVersion>, ConcreteReadError>;
}

const MAX_CACHED_BRANCHES: usize = 32;
const MAX_CACHED_MEMBERS: usize = 32;
const MAX_CACHED_HASH_REFERENCES: usize = 32;
const MAX_ACCOUNT_PROOF_CACHE_BYTES: usize = 64 * 1024;

#[derive(Default)]
pub(super) struct AccountProofCache {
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
struct BranchPosition {
    prefix: [u8; 64],
    length: usize,
    depth: usize,
}

struct CachedBranch {
    physical: Vec<u8>,
    canonical: Vec<u8>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ProvedHashReference {
    prefix: [u8; 64],
    length: usize,
    child_depth: usize,
    hash: [u8; 32],
}

impl AccountProofCache {
    fn branch(&self, position: &BranchPosition, physical: &[u8]) -> Option<Rc<CachedBranch>> {
        let entries = self.entries.borrow();
        let branch = entries.branches.get(position)?;
        (branch.physical == physical).then(|| Rc::clone(branch))
    }

    fn remember_branch(&self, position: BranchPosition, physical: &[u8], canonical: &[u8]) {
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

    fn member(&self, path: [u8; 32]) -> Option<Vec<u8>> {
        self.entries.borrow().members.get(&path).cloned()
    }

    fn stage_member(&self, path: [u8; 32], value: &[u8]) {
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

    fn hash_reference(&self, target: &[u8; 64]) -> Option<ProvedHashReference> {
        self.entries
            .borrow()
            .hash_references
            .iter()
            .filter(|reference| target.starts_with(&reference.prefix[..reference.length]))
            .max_by_key(|reference| reference.child_depth)
            .copied()
    }

    fn stage_hash_reference(&self, prefix: &[u8], child_depth: usize, hash: [u8; 32]) {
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

    fn discard_pending(&self) {
        let mut entries = self.entries.borrow_mut();
        entries.bytes -= entries.pending_bytes;
        entries.pending_bytes = 0;
        entries.pending_members.clear();
        entries.pending_references.clear();
    }

    fn finish_proof(&self, verified: bool) {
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

pub(super) fn verify_account_path<S: PhysicalTrieStore>(
    store: &S,
    path: [u8; 32],
    cache: &AccountProofCache,
) -> Result<PathProof, ConcreteReadError> {
    if let Some(value) = cache.member(path) {
        return Ok(PathProof::Member(value));
    }
    let context = Context {
        store,
        target: bytes_to_nibbles(path),
        node_column: "2",
        value_column: "3",
        value_prefix: |path| path,
        schema: TrieSchema::Account,
        account_cache: Some(cache),
    };
    let result = match cache.hash_reference(&context.target) {
        Some(reference) => context
            .verify_child(
                reference.hash,
                &reference.prefix[..reference.length],
                reference.child_depth,
            )
            .and_then(VerifiedNode::into_proof),
        None => context.verify(store.identity().state_root),
    };
    cache.finish_proof(result.is_ok());
    result
}

/// Authenticates membership or non-membership for one already-hashed trie key.
pub(crate) fn verify_path<S: PhysicalTrieStore>(
    store: &S,
    root: [u8; 32],
    path: [u8; 32],
    node_column: &str,
    value_column: &str,
    value_prefix: impl Fn([u8; 32]) -> [u8; 32] + Copy,
    schema: TrieSchema,
) -> Result<PathProof, ConcreteReadError> {
    Context {
        store,
        target: bytes_to_nibbles(path),
        node_column,
        value_column,
        value_prefix,
        schema,
        account_cache: None,
    }
    .verify(root)
}

/// Traverses and authenticates every live leaf under one storage root.
///
/// A successful result is complete for that root. Resource exhaustion and any missing or
/// malformed dependency return an error and never expose the partially accumulated entries.
mod account_inventory;
mod storage_inventory;

pub(crate) use account_inventory::{AccountInventory, inventory_account_trie};
pub(crate) use storage_inventory::{inventory_storage_trie, inventory_touched_storage_trie};

struct Context<'a, S, F> {
    store: &'a S,
    target: [u8; 64],
    node_column: &'a str,
    value_column: &'a str,
    value_prefix: F,
    schema: TrieSchema,
    account_cache: Option<&'a AccountProofCache>,
}

struct VerifiedNode {
    canonical: Vec<u8>,
    proof: Option<PathProof>,
}

impl VerifiedNode {
    fn into_proof(self) -> Result<PathProof, ConcreteReadError> {
        self.proof
            .ok_or_else(|| corrupt("physical trie path produced no proof outcome"))
    }
}

impl<S: PhysicalTrieStore, F: Fn([u8; 32]) -> [u8; 32] + Copy> Context<'_, S, F> {
    fn verify(self, root: [u8; 32]) -> Result<PathProof, ConcreteReadError> {
        if root == super::codec::empty_trie_root() {
            return Ok(PathProof::NonMember);
        }
        let raw = self
            .store
            .node(self.node_column, root)?
            .ok_or_else(|| ConcreteReadError::HistoryUnavailable(self.store.identity()))?;
        let verified = self.node(&raw, &[], true, 0)?;
        if keccak256(&verified.canonical) != root {
            return Err(corrupt("physical trie root hash mismatch"));
        }
        verified.into_proof()
    }

    fn copy(&self, raw: &[u8]) -> Result<Vec<u8>, ConcreteReadError> {
        let mut out = Vec::new();
        out.try_reserve_exact(raw.len())
            .map_err(|_| corrupt("canonical allocation failed"))?;
        out.extend_from_slice(raw);
        Ok(out)
    }
    fn child(
        &self,
        raw: &[u8],
        prefix: &[u8],
        follows_target: bool,
        depth: usize,
    ) -> Result<VerifiedNode, ConcreteReadError> {
        let physical_is_list = exact_rlp(raw, "physical trie child")?.is_list();
        let mut verified = self.node(raw, prefix, follows_target, depth)?;
        if physical_is_list && verified.canonical.len() >= 32 {
            verified.canonical = super::witness_rlp::data(&keccak256(&verified.canonical))?;
        }
        Ok(verified)
    }
    fn node(
        &self,
        raw: &[u8],
        prefix: &[u8],
        follows_target: bool,
        depth: usize,
    ) -> Result<VerifiedNode, ConcreteReadError> {
        if depth > 128 || prefix.len() > 64 {
            return Err(corrupt("physical trie path exceeds its depth bound"));
        }
        let rlp = exact_rlp(raw, "physical trie node")?;
        if !rlp.is_list() {
            return self.reference(&rlp, raw, prefix, follows_target, depth);
        }
        match rlp.item_count().map_err(corrupt)? {
            16 => self.branch(&rlp, prefix, follows_target, depth),
            1 | 2 => self.short(&rlp, prefix, follows_target, depth),
            _ => Err(corrupt("physical trie node has invalid list arity")),
        }
    }
    fn reference(
        &self,
        rlp: &Rlp<'_>,
        raw: &[u8],
        prefix: &[u8],
        follows_target: bool,
        depth: usize,
    ) -> Result<VerifiedNode, ConcreteReadError> {
        let reference = rlp.data().map_err(corrupt)?;
        if reference.is_empty() {
            return Ok(VerifiedNode {
                canonical: self.copy(&[0x80])?,
                proof: follows_target.then_some(PathProof::NonMember),
            });
        }
        let hash: [u8; 32] = reference
            .try_into()
            .map_err(|_| corrupt("physical trie reference must be empty or 32 bytes"))?;
        if !follows_target {
            // Retain the reference only after its enclosing proof succeeds.
            if let Some(cache) = self.account_cache {
                cache.stage_hash_reference(prefix, depth + 1, hash);
            }
            return Ok(VerifiedNode {
                canonical: self.copy(raw)?,
                proof: None,
            });
        }
        let verified = self.verify_child(hash, prefix, depth + 1)?;
        Ok(VerifiedNode {
            canonical: self.copy(raw)?,
            proof: verified.proof,
        })
    }

    fn verify_child(
        &self,
        hash: [u8; 32],
        prefix: &[u8],
        depth: usize,
    ) -> Result<VerifiedNode, ConcreteReadError> {
        let child = self
            .store
            .node(self.node_column, hash)?
            .ok_or_else(|| ConcreteReadError::HistoryUnavailable(self.store.identity()))?;
        let verified = self.node(&child, prefix, true, depth)?;
        if keccak256(&verified.canonical) != hash {
            return Err(corrupt("physical trie child hash mismatch"));
        }
        Ok(verified)
    }

    fn branch(
        &self,
        rlp: &Rlp<'_>,
        prefix: &[u8],
        follows_target: bool,
        depth: usize,
    ) -> Result<VerifiedNode, ConcreteReadError> {
        if prefix.len() >= 64 {
            return Err(corrupt("physical branch extends past a complete key"));
        }
        let selected = follows_target.then(|| self.target[prefix.len()]);
        let cached = self.account_cache.map(|cache| {
            let mut position = BranchPosition {
                prefix: [0; 64],
                length: prefix.len(),
                depth,
            };
            position.prefix[..prefix.len()].copy_from_slice(prefix);
            (cache, position)
        });
        // Cached siblings already passed canonical reconstruction in this read view.
        // The selected child still proves membership or non-membership for this key.
        if let Some((cache, position)) = &cached
            && let Some(branch) = cache.branch(position, rlp.as_raw())
        {
            if let Some(nibble) = selected {
                let mut child_prefix = [0; 64];
                child_prefix[..prefix.len()].copy_from_slice(prefix);
                child_prefix[prefix.len()] = nibble;
                let child = self.child(
                    rlp.at(usize::from(nibble)).map_err(corrupt)?.as_raw(),
                    &child_prefix[..prefix.len() + 1],
                    true,
                    depth + 1,
                )?;
                let prior = Rlp::new(&branch.canonical);
                if prior.at(usize::from(nibble)).map_err(corrupt)?.as_raw() == child.canonical {
                    return Ok(VerifiedNode {
                        canonical: self.copy(&branch.canonical)?,
                        proof: child.proof,
                    });
                }
                cache.discard_pending();
            } else {
                return Ok(VerifiedNode {
                    canonical: self.copy(&branch.canonical)?,
                    proof: None,
                });
            }
        }
        let mut children: [Option<VerifiedNode>; 16] = std::array::from_fn(|_| None);
        let mut proof = None;
        for (nibble, slot) in (0_u8..).zip(&mut children) {
            let mut child_prefix = [0_u8; 64];
            child_prefix[..prefix.len()].copy_from_slice(prefix);
            child_prefix[prefix.len()] = nibble;
            let child_follows = selected == Some(nibble);
            let mut child = self.child(
                rlp.at(usize::from(nibble)).map_err(corrupt)?.as_raw(),
                &child_prefix[..prefix.len() + 1],
                child_follows,
                depth + 1,
            )?;
            if child_follows {
                proof = child.proof.take();
            }
            *slot = Some(child);
        }
        use super::witness_rlp::Part;
        let parts: [Part<'_>; 17] = std::array::from_fn(|i| {
            if i == 16 {
                Part::Data(&[])
            } else {
                Part::Raw(&children[i].as_ref().unwrap().canonical)
            }
        });
        let canonical = super::witness_rlp::list(&parts)?;
        if let Some((cache, position)) = cached {
            cache.remember_branch(position, rlp.as_raw(), &canonical);
        }
        Ok(VerifiedNode { canonical, proof })
    }
    fn short(
        &self,
        rlp: &Rlp<'_>,
        prefix: &[u8],
        follows_target: bool,
        depth: usize,
    ) -> Result<VerifiedNode, ConcreteReadError> {
        let count = rlp.item_count().map_err(corrupt)?;
        let compact = rlp.at(0).map_err(corrupt)?.data().map_err(corrupt)?;
        let (terminal, part, part_len) = compact_view(compact)?;
        let length = prefix
            .len()
            .checked_add(part_len)
            .ok_or_else(|| corrupt("physical key width overflow"))?;
        if length > 64 {
            return Err(corrupt("physical short-node key exceeds 32 bytes"));
        }
        let mut leaf_path = [0_u8; 64];
        leaf_path[..prefix.len()].copy_from_slice(prefix);
        leaf_path[prefix.len()..length].copy_from_slice(&part[..part_len]);
        let matches = self.target[prefix.len()..].starts_with(&part[..part_len]);
        use super::witness_rlp::Part;
        if terminal {
            if length != 64 {
                return Err(corrupt("physical leaf key is not 32 bytes"));
            }
            let value_prefix = (self.value_prefix)(nibbles_to_bytes(&leaf_path)?);
            let cached = self
                .account_cache
                .and_then(|cache| cache.member(value_prefix));
            let from_store = cached.is_none();
            let value = match cached {
                Some(value) => value,
                None => {
                    self.store
                        .value(
                            self.value_column,
                            value_prefix,
                            self.store.identity().period,
                        )?
                        .ok_or_else(|| {
                            ConcreteReadError::HistoryUnavailable(self.store.identity())
                        })?
                        .value
                }
            };
            if value.is_empty() {
                return Err(corrupt("physical trie references a tombstoned value"));
            }
            let content = if count == 2 {
                rlp.at(1).map_err(corrupt)?.data().map_err(corrupt)?
            } else {
                &[]
            };
            if !content.is_empty() && content.len() != 32 && content.len() > 8 {
                return Err(corrupt("physical leaf has invalid inline value width"));
            }
            if !content.is_empty() && content.len() <= 8 && content != value {
                return Err(corrupt("physical inline leaf and versioned value differ"));
            }
            let commitment = match self.schema {
                TrieSchema::Account => {
                    account_commitment_rlp(&super::codec::decode_physical_account(&value)?)?
                }
                TrieSchema::Storage => super::witness_rlp::data(&value)?,
            };
            let canonical =
                super::witness_rlp::list(&[Part::Data(compact), Part::Data(&commitment)])?;
            if content.len() == 32 && keccak256(&canonical).as_slice() != content {
                return Err(corrupt("physical leaf hash hint does not match its value"));
            }
            // The enclosing proof authenticates these bytes up to the pinned root.
            // A sibling behind an unopened hash reference never reaches this point.
            if from_store && let Some(cache) = self.account_cache {
                cache.stage_member(value_prefix, &value);
            }
            let exact_target = follows_target && matches && leaf_path == self.target;
            return Ok(VerifiedNode {
                canonical,
                proof: if follows_target {
                    Some(if exact_target {
                        PathProof::Member(value)
                    } else {
                        PathProof::NonMember
                    })
                } else {
                    None
                },
            });
        }
        if count != 2 {
            return Err(corrupt("physical extension node has no child"));
        }
        let child = self.child(
            rlp.at(1).map_err(corrupt)?.as_raw(),
            &leaf_path[..length],
            follows_target && matches,
            depth + 1,
        )?;
        Ok(VerifiedNode {
            canonical: super::witness_rlp::list(&[
                Part::Data(compact),
                Part::Raw(&child.canonical),
            ])?,
            proof: if follows_target && !matches {
                Some(PathProof::NonMember)
            } else {
                child.proof
            },
        })
    }
}

fn compact_view(bytes: &[u8]) -> Result<(bool, [u8; 64], usize), ConcreteReadError> {
    let first = *bytes
        .first()
        .ok_or_else(|| corrupt("physical short-node compact key is empty"))?;
    let flag = first >> 4;
    if flag > 3 || flag & 1 == 0 && first & 15 != 0 {
        return Err(corrupt("physical short-node compact key has invalid flags"));
    }
    let length = (bytes.len() - 1)
        .checked_mul(2)
        .and_then(|n| n.checked_add((flag & 1) as usize))
        .ok_or_else(|| corrupt("compact width overflow"))?;
    if length > 64 {
        return Err(corrupt("physical compact key exceeds 64 nibbles"));
    }
    let mut out = [0_u8; 64];
    let mut cursor = 0;
    if flag & 1 != 0 {
        out[0] = first & 15;
        cursor = 1;
    }
    for byte in &bytes[1..] {
        out[cursor] = byte >> 4;
        out[cursor + 1] = byte & 15;
        cursor += 2;
    }
    Ok((flag & 2 != 0, out, length))
}

fn decode_compact(bytes: &[u8]) -> Result<(bool, Vec<u8>), ConcreteReadError> {
    let Some(first) = bytes.first().copied() else {
        return Err(corrupt("physical short-node compact key is empty"));
    };
    let flag = first >> 4;
    if flag > 3 || flag & 1 == 0 && first & 0x0f != 0 {
        return Err(corrupt("physical short-node compact key has invalid flags"));
    }
    let mut output = Vec::with_capacity(bytes.len() * 2);
    if flag & 1 != 0 {
        output.push(first & 0x0f);
    }
    for byte in &bytes[1..] {
        output.extend([byte >> 4, byte & 0x0f]);
    }
    Ok((flag & 2 != 0, output))
}

fn bytes_to_nibbles(bytes: [u8; 32]) -> [u8; 64] {
    let mut output = [0_u8; 64];
    for (index, byte) in bytes.into_iter().enumerate() {
        output[index * 2] = byte >> 4;
        output[index * 2 + 1] = byte & 0x0f;
    }
    output
}

fn nibbles_to_bytes(nibbles: &[u8]) -> Result<[u8; 32], ConcreteReadError> {
    if nibbles.len() != 64 || nibbles.iter().any(|nibble| *nibble > 0x0f) {
        return Err(corrupt("physical trie key has invalid nibbles"));
    }
    let mut output = [0_u8; 32];
    for index in 0..32 {
        output[index] = nibbles[index * 2] << 4 | nibbles[index * 2 + 1];
    }
    Ok(output)
}

fn exact_rlp<'a>(bytes: &'a [u8], label: &str) -> Result<Rlp<'a>, ConcreteReadError> {
    let rlp = Rlp::new(bytes);
    if rlp.payload_info().map_err(corrupt)?.total() != bytes.len() {
        return Err(corrupt(format!("{label} has trailing bytes")));
    }
    Ok(rlp)
}

fn hex_hash(hash: [u8; 32]) -> String {
    use std::fmt::Write;

    let mut output = String::with_capacity(64);
    for byte in hash {
        write!(output, "{byte:02x}").expect("writing to a String cannot fail");
    }
    output
}

#[cfg(test)]
mod tests;
