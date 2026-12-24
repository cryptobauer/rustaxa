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

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use rlp::{Rlp, RlpStream};
use rustaxa_types::FinalChainBlockNumber;
use rustaxa_types::concrete_state::{ConcreteReadError, ConcreteStateIdentity};

use super::codec::{account_commitment_rlp, corrupt, keccak256, physical_account_commitment_rlp};

use rustaxa_types::validator_signals::network::transaction_batch;

mod account_proof_cache;
mod canonical_node;
mod reference;
pub(super) use reference::Canonical;
mod leaf;
mod validated_leaf;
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
    fn node_bytes<'a>(
        &'a self,
        column: &str,
        hash: &'a [u8; 32],
    ) -> Result<Option<Cow<'a, [u8]>>, ConcreteReadError> {
        self.node(column, *hash).map(|row| row.map(Cow::Owned))
    }
    fn value(
        &self,
        column: &str,
        prefix: [u8; 32],
        period: FinalChainBlockNumber,
    ) -> Result<Option<SelectedVersion>, ConcreteReadError>;
    /// Select the same version as value. A proof can use a sibling in place.
    fn proof_value<'a>(
        &'a self,
        column: &str,
        key: &'a [u8; 40],
    ) -> Result<Option<Cow<'a, [u8]>>, ConcreteReadError> {
        let (prefix, suffix) = key.split_at(32);
        let period = FinalChainBlockNumber::new(u64::from_be_bytes(
            suffix.try_into().expect("eight-byte period"),
        ));
        self.value(column, prefix.try_into().expect("32-byte prefix"), period)
            .map(|row| row.map(|v| Cow::Owned(v.value)))
    }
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
pub(crate) struct ProjectionBranches {
    parsed: RefCell<Vec<Option<validated_leaf::Entry>>>,
    paths: RefCell<[Option<AccountPath>; 4]>,
    nodes: RefCell<HashMap<[u8; 32], ProjectionBranch>>,
    hits: Cell<u64>,
    #[cfg(test)]
    leaf_hits: Cell<u64>,
    leaves: RefCell<Vec<Option<ProjectionLeaf>>>,
    #[cfg(test)]
    digest_hits: Cell<usize>,
    verified: RefCell<Vec<Option<reference::VerifiedBytes>>>,
    encoded: RefCell<HashMap<[u8; 32], Vec<u8>>>,
}

struct AccountPath {
    address: [u8; 20],
    prefix: [u8; 32],
}

struct ProjectionLeaf {
    hash: [u8; 32],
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
    // A transfer normally reads both accounts before mutation and proves
    // them again afterwards. Only the address determines the version prefix.
    pub(super) fn account_path(&self, address: [u8; 20]) -> [u8; 32] {
        let mut paths = self.paths.borrow_mut();
        if let Some(path) = paths.iter().flatten().find(|path| path.address == address) {
            return path.prefix;
        }
        let prefix = super::codec::account_version_prefix(address);
        paths.rotate_right(1);
        paths[0] = Some(AccountPath { address, prefix });
        prefix
    }

    pub(super) fn clear(&self) {
        self.nodes.borrow_mut().clear();
        // Leaf encodings and branch digests depend only on their exact inputs.
        self.hits.set(0);
        #[cfg(test)]
        self.leaf_hits.set(0);
    }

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

    fn remember(&self, hash: [u8; 32], raw: Cow<'_, [u8]>, prefix: &[u8], depth: usize) {
        const MAX_BRANCHES: usize = 128;
        const MAX_RAW_BYTES: usize = 1024;

        let mut nodes = self.nodes.borrow_mut();
        if nodes.len() >= MAX_BRANCHES
            || match &raw {
                Cow::Owned(v) => v.capacity(),
                Cow::Borrowed(b) => b.len(),
            } > MAX_RAW_BYTES
        {
            return;
        }
        let Some(branch) = super::witness_rlp::HashBranch::parse(&Rlp::new(&raw)) else {
            return;
        };
        let children = branch.children.map(|hash| hash.copied());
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
                raw: raw.into_owned(),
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

struct VerifiedNode<'raw> {
    canonical: Canonical<'raw>,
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
            .node_bytes(self.node_column, &hash)?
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
        if !verified
            .canonical
            .matches_hash(&hash, self.projection_branches, |bytes| self.hash(bytes))
        {
            return Err(corrupt(mismatch));
        }
        let proof = verified.proof;
        drop(verified.canonical);
        if let Some(cache) = self.projection_branches {
            cache.remember(hash, raw, prefix, depth);
        }
        Ok(proof)
    }

    fn copy(&self, raw: &[u8]) -> Result<Vec<u8>, ConcreteReadError> {
        let mut out = Vec::new();
        out.try_reserve_exact(raw.len())
            .map_err(|_| corrupt("canonical allocation failed"))?;
        out.extend_from_slice(raw);
        Ok(out)
    }
    fn child<'raw>(
        &self,
        raw: &'raw [u8],
        prefix: &[u8],
        follows_target: bool,
        depth: usize,
    ) -> Result<VerifiedNode<'raw>, ConcreteReadError> {
        if let Some(leaf) = self
            .projection_branches
            .and_then(|cache| cache.parsed_leaf(raw, prefix))
        {
            Self::check_depth(prefix, depth)?;
            return self.checked_leaf(leaf.key, leaf.compact(), follows_target, None, || {
                Ok(&leaf.hint)
            });
        }
        let rlp = exact_rlp(raw, "physical trie child")?;
        Self::check_depth(prefix, depth)?;
        let physical_is_list = rlp.is_list();
        let mut verified = self.decoded_node(&rlp, raw, prefix, follows_target, depth)?;
        if physical_is_list
            && let Canonical::Raw(bytes) = &verified.canonical
            && bytes.len() >= 32
        {
            verified.canonical = Canonical::Hash(self.hash(bytes));
        }
        Ok(verified)
    }
    fn node<'raw>(
        &self,
        raw: &'raw [u8],
        prefix: &[u8],
        follows_target: bool,
        depth: usize,
    ) -> Result<VerifiedNode<'raw>, ConcreteReadError> {
        Self::check_depth(prefix, depth)?;
        let rlp = exact_rlp(raw, "physical trie node")?;
        self.decoded_node(&rlp, raw, prefix, follows_target, depth)
    }

    fn check_depth(prefix: &[u8], depth: usize) -> Result<(), ConcreteReadError> {
        if depth > 128 || prefix.len() > 64 {
            return Err(corrupt("physical trie path exceeds its depth bound"));
        }
        Ok(())
    }

    fn decoded_node<'raw>(
        &self,
        rlp: &Rlp<'raw>,
        raw: &'raw [u8],
        prefix: &[u8],
        follows_target: bool,
        depth: usize,
    ) -> Result<VerifiedNode<'raw>, ConcreteReadError> {
        if !rlp.is_list() {
            return self.reference(rlp, raw, prefix, follows_target, depth);
        }
        let fields = super::witness_rlp::branch_fields(rlp);
        let count = match &fields {
            Some(_) => 16,
            None => rlp.item_count().map_err(corrupt)?,
        };
        match count {
            16 => self.branch(rlp, prefix, follows_target, depth, fields.as_ref()),
            1 | 2 => self.short(rlp, prefix, follows_target, depth),
            _ => Err(corrupt("physical trie node has invalid list arity")),
        }
    }
    fn reference<'raw>(
        &self,
        rlp: &Rlp<'raw>,
        raw: &'raw [u8],
        prefix: &[u8],
        follows_target: bool,
        depth: usize,
    ) -> Result<VerifiedNode<'raw>, ConcreteReadError> {
        let reference = rlp.data().map_err(corrupt)?;
        if reference.is_empty() {
            return Ok(VerifiedNode {
                canonical: Canonical::Raw(Cow::Borrowed(&[0x80])),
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
                canonical: Canonical::Raw(Cow::Borrowed(raw)),
                proof: None,
            });
        }
        let proof = self.verify_child(hash, prefix, depth + 1)?;
        Ok(VerifiedNode {
            canonical: Canonical::Raw(Cow::Borrowed(raw)),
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
}

fn compact_shape(bytes: &[u8]) -> Result<(bool, usize), ConcreteReadError> {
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
    Ok((flag & 2 != 0, length))
}

fn leaf_key(prefix: &[u8], compact: &[u8]) -> Result<[u8; 32], ConcreteReadError> {
    // The caller checked the flags and total width. The compact suffix
    // already has the byte alignment of the complete key.
    if prefix.iter().any(|n| *n > 15) {
        return Err(corrupt("physical trie key has invalid nibbles"));
    }
    let mut out = [0; 32];
    let (pairs, tail) = prefix.as_chunks::<2>();
    for (dest, pair) in out.iter_mut().zip(pairs) {
        *dest = (pair[0] << 4) | pair[1];
    }
    if let [high] = tail {
        out[pairs.len()] = high << 4 | (compact[0] & 15);
    }
    out[prefix.len().div_ceil(2)..].copy_from_slice(&compact[1..]);
    Ok(out)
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
