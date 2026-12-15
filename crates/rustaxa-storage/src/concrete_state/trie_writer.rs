//! Incremental updates for the chain's persisted Merkle-Patricia trie encoding.
//!
//! The writer resolves only nodes on touched paths. Unchanged hashed siblings
//! remain references, while changed branches and roots use the reference
//! 16-child physical encoding and 17-child canonical hash encoding. Values are
//! supplied separately because the database versions them outside trie nodes.

#![deny(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss
)]

use rlp::{Rlp, RlpStream};
use rustaxa_types::concrete_state::ConcreteReadError;

use super::codec::{corrupt, keccak256};
use super::physical_node::{ProjectionBranches, TrieSchema};

pub(crate) trait TrieWriteStore {
    fn projection(&self) -> Option<&ProjectionBranches> {
        None
    }
    fn node(&self, column: &str, hash: [u8; 32]) -> Result<Option<Vec<u8>>, ConcreteReadError>;
    fn value(&self, key: [u8; 32]) -> Result<Option<Vec<u8>>, ConcreteReadError>;
}

pub(crate) struct IncrementalTrie<'a, S> {
    store: &'a S,
    node_column: &'a str,
    schema: TrieSchema,
    root: Node,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct TrieCommit {
    pub(crate) root: [u8; 32],
    pub(crate) nodes: Vec<([u8; 32], Vec<u8>)>,
}

#[derive(Clone)]
enum Node {
    Empty,
    Hash([u8; 32]),
    Leaf { part: Vec<u8>, value: Vec<u8> },
    Extension { part: Vec<u8>, child: Box<Node> },
    Branch(Box<[Node; 16]>),
}

struct Encoded {
    canonical_field: Vec<u8>,
    physical_field: Vec<u8>,
    hash: Option<[u8; 32]>,
}

impl<'a, S: TrieWriteStore> IncrementalTrie<'a, S> {
    pub(crate) fn new(
        store: &'a S,
        node_column: &'a str,
        schema: TrieSchema,
        root: [u8; 32],
    ) -> Self {
        let root = if root == super::codec::empty_trie_root() {
            Node::Empty
        } else {
            Node::Hash(root)
        };
        Self {
            store,
            node_column,
            schema,
            root,
        }
    }

    /// Inserts or replaces one already-hashed 32-byte trie path.
    pub(crate) fn put(&mut self, key: [u8; 32], value: Vec<u8>) -> Result<(), ConcreteReadError> {
        if value.is_empty() {
            return Err(corrupt("a live trie value cannot be empty"));
        }
        let path = bytes_to_nibbles(key);
        self.root = insert(
            self.store,
            self.node_column,
            self.schema,
            std::mem::replace(&mut self.root, Node::Empty),
            &path,
            &[],
            value,
        )?;
        Ok(())
    }

    /// Deletes a path. Missing paths are a no-op, matching the reference trie,
    /// and return `false` so callers do not invent a physical tombstone.
    pub(crate) fn delete(&mut self, key: [u8; 32]) -> Result<bool, ConcreteReadError> {
        let path = bytes_to_nibbles(key);
        let (root, changed) = delete(
            self.store,
            self.node_column,
            self.schema,
            std::mem::replace(&mut self.root, Node::Empty),
            &path,
            &[],
        )?;
        self.root = root;
        Ok(changed)
    }

    /// Computes the root and the content-addressed node rows created by all
    /// preceding updates without mutating the backing store.
    pub(crate) fn commit(&self) -> Result<TrieCommit, ConcreteReadError> {
        if matches!(self.root, Node::Empty) {
            return Ok(TrieCommit {
                root: super::codec::empty_trie_root(),
                nodes: Vec::new(),
            });
        }
        if let Node::Hash(root) = self.root {
            return Ok(TrieCommit {
                root,
                nodes: Vec::new(),
            });
        }
        let mut nodes = Vec::new();
        let encoded = encode_node(
            self.store.projection(),
            self.schema,
            &self.root,
            true,
            &mut nodes,
        )?;
        let root = encoded
            .hash
            .ok_or_else(|| corrupt("non-empty trie root was not hashed"))?;
        Ok(TrieCommit { root, nodes })
    }
}

fn insert<S: TrieWriteStore>(
    store: &S,
    node_column: &str,
    schema: TrieSchema,
    node: Node,
    remaining: &[u8],
    prefix: &[u8],
    value: Vec<u8>,
) -> Result<Node, ConcreteReadError> {
    match node {
        Node::Empty => Ok(Node::Leaf {
            part: remaining.to_vec(),
            value,
        }),
        Node::Hash(hash) => {
            let resolved = resolve_hash(store, node_column, schema, hash, prefix)?;
            insert(
                store,
                node_column,
                schema,
                resolved,
                remaining,
                prefix,
                value,
            )
        }
        Node::Leaf {
            part,
            value: old_value,
        } => {
            let common = common_prefix(remaining, &part);
            if common == part.len() && common == remaining.len() {
                return Ok(Node::Leaf { part, value });
            }
            let mut children = empty_children();
            let old_pivot = part[common] as usize;
            children[old_pivot] = if common + 1 == part.len() {
                Node::Leaf {
                    part: Vec::new(),
                    value: old_value,
                }
            } else {
                Node::Leaf {
                    part: part[common + 1..].to_vec(),
                    value: old_value,
                }
            };
            let new_pivot = remaining[common] as usize;
            children[new_pivot] = Node::Leaf {
                part: remaining[common + 1..].to_vec(),
                value,
            };
            let branch = Node::Branch(Box::new(children));
            if common == 0 {
                Ok(branch)
            } else {
                Ok(Node::Extension {
                    part: part[..common].to_vec(),
                    child: Box::new(branch),
                })
            }
        }
        Node::Extension { part, child } => {
            let common = common_prefix(remaining, &part);
            if common == part.len() {
                let mut child_prefix = prefix.to_vec();
                child_prefix.extend_from_slice(&part);
                let child = insert(
                    store,
                    node_column,
                    schema,
                    *child,
                    &remaining[common..],
                    &child_prefix,
                    value,
                )?;
                return Ok(Node::Extension {
                    part,
                    child: Box::new(child),
                });
            }
            let mut children = empty_children();
            let old_pivot = part[common] as usize;
            children[old_pivot] = if common + 1 == part.len() {
                *child
            } else {
                Node::Extension {
                    part: part[common + 1..].to_vec(),
                    child,
                }
            };
            let new_pivot = remaining[common] as usize;
            children[new_pivot] = Node::Leaf {
                part: remaining[common + 1..].to_vec(),
                value,
            };
            let branch = Node::Branch(Box::new(children));
            if common == 0 {
                Ok(branch)
            } else {
                Ok(Node::Extension {
                    part: part[..common].to_vec(),
                    child: Box::new(branch),
                })
            }
        }
        Node::Branch(mut children) => {
            let (&pivot, rest) = remaining
                .split_first()
                .ok_or_else(|| corrupt("branch reached the end of a fixed-width trie key"))?;
            let mut child_prefix = prefix.to_vec();
            child_prefix.push(pivot);
            children[pivot as usize] = insert(
                store,
                node_column,
                schema,
                std::mem::replace(&mut children[pivot as usize], Node::Empty),
                rest,
                &child_prefix,
                value,
            )?;
            Ok(Node::Branch(children))
        }
    }
}

fn delete<S: TrieWriteStore>(
    store: &S,
    node_column: &str,
    schema: TrieSchema,
    node: Node,
    remaining: &[u8],
    prefix: &[u8],
) -> Result<(Node, bool), ConcreteReadError> {
    match node {
        Node::Empty => Ok((Node::Empty, false)),
        Node::Hash(hash) => {
            let resolved = resolve_hash(store, node_column, schema, hash, prefix)?;
            let (updated, changed) =
                delete(store, node_column, schema, resolved, remaining, prefix)?;
            Ok((if changed { updated } else { Node::Hash(hash) }, changed))
        }
        Node::Leaf { part, value } => {
            if part == remaining {
                Ok((Node::Empty, true))
            } else {
                Ok((Node::Leaf { part, value }, false))
            }
        }
        Node::Extension { part, child } => {
            if !remaining.starts_with(&part) {
                return Ok((Node::Extension { part, child }, false));
            }
            let mut child_prefix = prefix.to_vec();
            child_prefix.extend_from_slice(&part);
            let (child, changed) = delete(
                store,
                node_column,
                schema,
                *child,
                &remaining[part.len()..],
                &child_prefix,
            )?;
            if !changed {
                return Ok((
                    Node::Extension {
                        part,
                        child: Box::new(child),
                    },
                    false,
                ));
            }
            match child {
                Node::Empty => Ok((Node::Empty, true)),
                Node::Leaf {
                    part: child_part,
                    value,
                } => Ok((
                    Node::Leaf {
                        part: [part, child_part].concat(),
                        value,
                    },
                    true,
                )),
                Node::Extension {
                    part: child_part,
                    child,
                } => Ok((
                    Node::Extension {
                        part: [part, child_part].concat(),
                        child,
                    },
                    true,
                )),
                child => Ok((
                    Node::Extension {
                        part,
                        child: Box::new(child),
                    },
                    true,
                )),
            }
        }
        Node::Branch(mut children) => {
            let Some((&pivot, rest)) = remaining.split_first() else {
                return Ok((Node::Branch(children), false));
            };
            let mut child_prefix = prefix.to_vec();
            child_prefix.push(pivot);
            let (child, changed) = delete(
                store,
                node_column,
                schema,
                std::mem::replace(&mut children[pivot as usize], Node::Empty),
                rest,
                &child_prefix,
            )?;
            children[pivot as usize] = child;
            if !changed {
                return Ok((Node::Branch(children), false));
            }
            let present = children
                .iter()
                .enumerate()
                .filter(|(_, child)| !matches!(child, Node::Empty))
                .map(|(index, _)| index)
                .collect::<Vec<_>>();
            if present.len() != 1 {
                return Ok((Node::Branch(children), true));
            }
            let only = present[0];
            let mut child = std::mem::replace(&mut children[only], Node::Empty);
            let nibble = u8::try_from(only).expect("trie branch has 16 children");
            if let Node::Hash(hash) = child {
                let mut only_prefix = prefix.to_vec();
                only_prefix.push(nibble);
                child = resolve_hash(store, node_column, schema, hash, &only_prefix)?;
            }
            let result = match child {
                Node::Leaf { part, value } => Node::Leaf {
                    part: [vec![nibble], part].concat(),
                    value,
                },
                Node::Extension { part, child } => Node::Extension {
                    part: [vec![nibble], part].concat(),
                    child,
                },
                child => Node::Extension {
                    part: vec![nibble],
                    child: Box::new(child),
                },
            };
            Ok((result, true))
        }
    }
}

mod node_codec;
use node_codec::{encode_node, resolve_hash};

fn empty_children() -> [Node; 16] {
    std::array::from_fn(|_| Node::Empty)
}

fn common_prefix(left: &[u8], right: &[u8]) -> usize {
    left.iter()
        .zip(right)
        .take_while(|(left, right)| left == right)
        .count()
}

fn bytes_to_nibbles(bytes: [u8; 32]) -> [u8; 64] {
    let mut nibbles = [0_u8; 64];
    for (index, byte) in bytes.into_iter().enumerate() {
        nibbles[index * 2] = byte >> 4;
        nibbles[index * 2 + 1] = byte & 0x0f;
    }
    nibbles
}

fn nibbles_to_bytes(nibbles: &[u8]) -> Result<[u8; 32], ConcreteReadError> {
    if nibbles.len() != 64 || nibbles.iter().any(|nibble| *nibble > 0x0f) {
        return Err(corrupt("invalid fixed-width nibble path"));
    }
    let mut bytes = [0_u8; 32];
    for index in 0..32 {
        bytes[index] = (nibbles[index * 2] << 4) | nibbles[index * 2 + 1];
    }
    Ok(bytes)
}

fn encode_compact<'a>(
    part: &[u8],
    terminal: bool,
    buffer: &'a mut [u8; 33],
) -> std::borrow::Cow<'a, [u8]> {
    use std::borrow::Cow;
    let size = part.len() / 2 + 1;
    // An extension can end at an unopened hash. Preserve oversized parts
    // without truncating them.
    if size > buffer.len() {
        let mut bytes = vec![0; size];
        write_compact(part, terminal, &mut bytes);
        return Cow::Owned(bytes);
    }
    write_compact(part, terminal, &mut buffer[..size]);
    Cow::Borrowed(&buffer[..size])
}
fn write_compact(part: &[u8], terminal: bool, compact: &mut [u8]) {
    let odd = part.len() % 2 == 1;
    compact[0] = (terminal as u8) << 5;
    let mut source = part;
    if odd {
        compact[0] |= 0x10 | part[0];
        source = &part[1..];
    }
    for (index, pair) in source.as_chunks::<2>().0.iter().enumerate() {
        compact[index + 1] = (pair[0] << 4) | pair[1];
    }
}

fn decode_compact(compact: &[u8]) -> Result<(bool, Vec<u8>), ConcreteReadError> {
    if compact.is_empty() || compact[0] & 0xc0 != 0 {
        return Err(corrupt("invalid compact trie key flags"));
    }
    let terminal = compact[0] & 0x20 != 0;
    let odd = compact[0] & 0x10 != 0;
    if !odd && compact[0] & 0x0f != 0 {
        return Err(corrupt("invalid compact trie key padding"));
    }
    let mut part = Vec::with_capacity(compact.len() * 2);
    if odd {
        part.push(compact[0] & 0x0f);
    }
    for byte in &compact[1..] {
        part.push(byte >> 4);
        part.push(byte & 0x0f);
    }
    Ok((terminal, part))
}

#[cfg(test)]
mod tests;
