//! Verifies one key path in the persisted trie-node encoding.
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

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use rlp::{Rlp, RlpStream};
use rustaxa_types::FinalChainBlockNumber;
use rustaxa_types::concrete_state::{ConcreteReadError, ConcreteStateIdentity};

use super::codec::{account_commitment_rlp, corrupt, keccak256, physical_account_commitment_rlp};

use rustaxa_types::validator_signals::network::transaction_batch;

mod account_proof_cache;
pub(super) use account_proof_cache::AccountProofCache;
use account_proof_cache::BranchPosition;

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

pub(super) fn verify_account_path<S: PhysicalTrieStore>(
    store: &S,
    path: [u8; 32],
    cache: &AccountProofCache,
) -> Result<PathProof, ConcreteReadError> {
    if let Some(value) = cache.member(path) {
        transaction_batch::proof_reused();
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
        projection_branches: None,
    };
    let result = match cache.hash_reference(&context.target) {
        Some(reference) => {
            transaction_batch::proof_reused();
            context
                .verify_child(
                    reference.hash,
                    &reference.prefix[..reference.length],
                    reference.child_depth,
                )
                .and_then(proof_outcome)
        }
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
        projection_branches: None,
    }
    .verify(root)
}

/// Reuses authenticated direct branches during a single account projection.
#[derive(Default)]
pub(super) struct ProjectionBranches {
    nodes: RefCell<HashMap<[u8; 32], ProjectionBranch>>,
    hits: Cell<u64>,
    #[cfg(test)]
    leaf_hits: Cell<u64>,
    leaves: RefCell<HashMap<[u8; 32], ProjectionLeaf>>,
}

struct ProjectionLeaf {
    bytes: Vec<u8>,
    compact_len: usize,
    value_end: usize,
}

struct ProjectionBranch {
    raw: Vec<u8>,
    position: BranchPosition,
    children: [Option<[u8; 32]>; 16],
}

impl ProjectionBranches {
    #[cfg(test)]
    fn leaf_hits(&self) -> u64 {
        self.leaf_hits.get()
    }

    pub(super) fn verify<S: PhysicalTrieStore>(
        &self,
        store: &S,
        path: [u8; 32],
    ) -> Result<PathProof, ConcreteReadError> {
        Context {
            store,
            target: bytes_to_nibbles(path),
            node_column: "2",
            value_column: "3",
            value_prefix: |path| path,
            schema: TrieSchema::Account,
            account_cache: None,
            projection_branches: Some(self),
        }
        .verify(store.identity().state_root)
    }

    pub(super) fn hits(&self) -> u64 {
        self.hits.get()
    }

    fn canonical_leaf(
        &self,
        hint: [u8; 32],
        compact: &[u8],
        value: &[u8],
    ) -> Option<std::cell::Ref<'_, [u8]>> {
        std::cell::Ref::filter_map(self.leaves.borrow(), |leaves| {
            let leaf = leaves.get(&hint)?;
            (leaf.bytes[..leaf.compact_len] == *compact
                && leaf.bytes[leaf.compact_len..leaf.value_end] == *value)
                .then_some(&leaf.bytes[leaf.value_end..])
        })
        .ok()
    }

    fn remember_leaf(&self, hint: [u8; 32], compact: &[u8], value: &[u8], canonical: &[u8]) {
        const MAX_LEAVES: usize = 512;
        const MAX_LEAF_BYTES: usize = 256;

        let mut leaves = self.leaves.borrow_mut();
        if leaves.len() >= MAX_LEAVES
            || value.len() > MAX_LEAF_BYTES
            || canonical.len() > MAX_LEAF_BYTES
            || leaves.try_reserve(1).is_err()
        {
            return;
        }
        let std::collections::hash_map::Entry::Vacant(entry) = leaves.entry(hint) else {
            return;
        };
        let value_end = compact.len() + value.len();
        let mut bytes = Vec::new();
        if bytes
            .try_reserve_exact(value_end + canonical.len())
            .is_err()
        {
            return;
        }
        bytes.extend_from_slice(compact);
        bytes.extend_from_slice(value);
        bytes.extend_from_slice(canonical);
        entry.insert(ProjectionLeaf {
            bytes,
            compact_len: compact.len(),
            value_end,
        });
    }

    fn selected(
        &self,
        hash: [u8; 32],
        raw: &[u8],
        prefix: &[u8],
        depth: usize,
        target: &[u8; 64],
    ) -> Option<Option<[u8; 32]>> {
        let nodes = self.nodes.borrow();
        let branch = nodes.get(&hash)?;
        if branch.raw != raw
            || branch.position.prefix[..branch.position.length] != *prefix
            || branch.position.depth != depth
        {
            return None;
        }
        self.hits.set(self.hits.get().saturating_add(1));
        Some(branch.children[usize::from(target[prefix.len()])])
    }

    fn remember(&self, hash: [u8; 32], raw: Vec<u8>, prefix: &[u8], depth: usize) {
        const MAX_BRANCHES: usize = 128;
        const MAX_RAW_BYTES: usize = 1024;

        let mut nodes = self.nodes.borrow_mut();
        if nodes.len() >= MAX_BRANCHES || raw.capacity() > MAX_RAW_BYTES {
            return;
        }
        let rlp = Rlp::new(&raw);
        if !rlp.is_list() || rlp.item_count() != Ok(16) {
            return;
        }
        let mut children = [None; 16];
        for (child, slot) in rlp.iter().zip(&mut children) {
            // Embedded children have physical version dependencies.
            if !child.is_data() {
                return;
            }
            let Ok(reference) = child.data() else {
                return;
            };
            if !reference.is_empty() {
                let Ok(hash) = reference.try_into() else {
                    return;
                };
                *slot = Some(hash);
            }
        }
        if nodes.try_reserve(1).is_err() {
            return;
        }
        let mut position = BranchPosition {
            prefix: [0; 64],
            length: prefix.len(),
            depth,
        };
        position.prefix[..prefix.len()].copy_from_slice(prefix);
        nodes.insert(
            hash,
            ProjectionBranch {
                raw,
                position,
                children,
            },
        );
    }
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
    projection_branches: Option<&'a ProjectionBranches>,
}

struct VerifiedNode {
    canonical: Vec<u8>,
    // Set only after checking a leaf hint against these exact canonical bytes.
    canonical_hash: Option<[u8; 32]>,
    proof: Option<PathProof>,
}

fn proof_outcome(proof: Option<PathProof>) -> Result<PathProof, ConcreteReadError> {
    proof.ok_or_else(|| corrupt("physical trie path produced no proof outcome"))
}

impl<S: PhysicalTrieStore, F: Fn([u8; 32]) -> [u8; 32] + Copy> Context<'_, S, F> {
    fn hash(&self, bytes: &[u8]) -> [u8; 32] {
        let start = self
            .account_cache
            .and_then(|_| transaction_batch::node_work_start());
        let hash = keccak256(bytes);
        transaction_batch::node_hashed(start);
        hash
    }

    fn verified_hash(&self, node: &VerifiedNode) -> [u8; 32] {
        if self.projection_branches.is_some()
            && let Some(hash) = node.canonical_hash
        {
            #[cfg(test)]
            if let Some(branches) = self.projection_branches {
                branches.leaf_hits.set(branches.leaf_hits.get() + 1);
            }
            return hash;
        }
        self.hash(&node.canonical)
    }

    fn verify(self, root: [u8; 32]) -> Result<PathProof, ConcreteReadError> {
        if root == super::codec::empty_trie_root() {
            return Ok(PathProof::NonMember);
        }
        self.verify_hashed(root, &[], 0, "physical trie root hash mismatch")
            .and_then(proof_outcome)
    }

    fn verify_hashed(
        &self,
        hash: [u8; 32],
        prefix: &[u8],
        depth: usize,
        mismatch: &str,
    ) -> Result<Option<PathProof>, ConcreteReadError> {
        let raw = self
            .store
            .node(self.node_column, hash)?
            .ok_or_else(|| ConcreteReadError::HistoryUnavailable(self.store.identity()))?;
        if let Some(cache) = self.projection_branches
            && let Some(child) = cache.selected(hash, &raw, prefix, depth, &self.target)
        {
            let Some(child) = child else {
                return Ok(Some(PathProof::NonMember));
            };
            let mut child_prefix = [0; 64];
            child_prefix[..prefix.len()].copy_from_slice(prefix);
            child_prefix[prefix.len()] = self.target[prefix.len()];
            return self.verify_child(child, &child_prefix[..prefix.len() + 1], depth + 2);
        }
        let verified = self.node(&raw, prefix, true, depth)?;
        let canonical_hash = self.verified_hash(&verified);
        if canonical_hash != hash {
            return Err(corrupt(mismatch));
        }
        if let Some(cache) = self.projection_branches {
            cache.remember(hash, raw, prefix, depth);
        }
        Ok(verified.proof)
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
            let hash = self.verified_hash(&verified);
            verified.canonical = super::witness_rlp::data(&hash)?;
            verified.canonical_hash = None;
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
                canonical_hash: None,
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
                canonical_hash: None,
                canonical: self.copy(raw)?,
                proof: None,
            });
        }
        let proof = self.verify_child(hash, prefix, depth + 1)?;
        Ok(VerifiedNode {
            canonical_hash: None,
            canonical: self.copy(raw)?,
            proof,
        })
    }

    fn verify_child(
        &self,
        hash: [u8; 32],
        prefix: &[u8],
        depth: usize,
    ) -> Result<Option<PathProof>, ConcreteReadError> {
        self.verify_hashed(hash, prefix, depth, "physical trie child hash mismatch")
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
                    transaction_batch::proof_reused();
                    return Ok(VerifiedNode {
                        canonical_hash: None,
                        canonical: self.copy(&branch.canonical)?,
                        proof: child.proof,
                    });
                }
                cache.discard_pending();
            } else {
                transaction_batch::proof_reused();
                return Ok(VerifiedNode {
                    canonical_hash: None,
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
        Ok(VerifiedNode {
            canonical,
            canonical_hash: None,
            proof,
        })
    }

    fn canonical_leaf(
        &self,
        compact: &[u8],
        value: &[u8],
        hint: Option<[u8; 32]>,
    ) -> Result<(Vec<u8>, Option<[u8; 32]>), ConcreteReadError> {
        // A cached encoding applies only after reading the selected version again.
        // Comparing exact inputs keeps a different value on the normal error path.
        let projection = self.projection_branches;
        if let Some((cache, hash)) = projection.zip(hint)
            && let Some(canonical) = cache.canonical_leaf(hash, compact, value)
        {
            return Ok((self.copy(&canonical)?, Some(hash)));
        }
        use super::witness_rlp::Part;
        let commitment = match self.schema {
            TrieSchema::Account => physical_account_commitment_rlp(value)?,
            TrieSchema::Storage => super::witness_rlp::data(value)?,
        };
        let canonical = super::witness_rlp::list(&[Part::Data(compact), Part::Data(&commitment)])?;
        if let Some(hash) = hint {
            if self.hash(&canonical) != hash {
                return Err(corrupt("physical leaf hash hint does not match its value"));
            }
            if let Some(cache) = projection {
                cache.remember_leaf(hash, compact, value, &canonical);
            }
        }
        Ok((canonical, hint))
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
            let hint: Option<[u8; 32]> = content.try_into().ok();
            let (canonical, canonical_hash) = self.canonical_leaf(compact, &value, hint)?;
            // The enclosing proof authenticates these bytes up to the pinned root.
            // A sibling behind an unopened hash reference never reaches this point.
            if from_store && let Some(cache) = self.account_cache {
                cache.stage_member(value_prefix, &value);
            }
            let exact_target = follows_target && matches && leaf_path == self.target;
            return Ok(VerifiedNode {
                canonical,
                canonical_hash,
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
            canonical_hash: None,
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
