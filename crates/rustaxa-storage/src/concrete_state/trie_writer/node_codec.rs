//! Authentication and encoding of persisted trie nodes.

use super::*;

struct Decoded {
    node: Node,
    canonical: Vec<u8>,
    checked_hint: Option<[u8; 32]>,
}

impl Decoded {
    fn hash(&self) -> [u8; 32] {
        self.checked_hint
            .unwrap_or_else(|| keccak256(&self.canonical))
    }
    fn append_child(self, parent: &mut RlpStream) -> Node {
        match self.node {
            Node::Empty => {
                parent.append_empty_data();
            }
            Node::Hash(hash) => {
                parent.append(&hash.as_slice());
            }
            _ if self.canonical.len() >= 32 => {
                parent.append(&self.hash().as_slice());
            }
            _ => {
                parent.append_raw(&self.canonical, 1);
            }
        }
        self.node
    }
}

pub(super) fn resolve_hash<S: TrieWriteStore>(
    store: &S,
    node_column: &str,
    schema: TrieSchema,
    hash: [u8; 32],
    prefix: &[u8],
) -> Result<Node, ConcreteReadError> {
    let raw = store
        .node(node_column, hash)?
        .ok_or_else(|| corrupt("missing content-addressed trie node"))?;
    if !exact_rlp(&raw)?.is_list() {
        return Err(corrupt("content-addressed trie node row must be a list"));
    }
    let decoded = decode_node(store, schema, &raw, prefix)?;
    if decoded.hash() != hash {
        return Err(corrupt(
            "loaded trie node bytes do not match their hash key",
        ));
    }
    Ok(decoded.node)
}

fn decode_node<S: TrieWriteStore>(
    store: &S,
    schema: TrieSchema,
    raw: &[u8],
    prefix: &[u8],
) -> Result<Decoded, ConcreteReadError> {
    let rlp = exact_rlp(raw)?;
    if !rlp.is_list() {
        let data = rlp.data().map_err(corrupt)?;
        if data.is_empty() {
            return Ok(Decoded {
                checked_hint: None,
                node: Node::Empty,
                canonical: Vec::new(),
            });
        }
        let hash = data
            .try_into()
            .map_err(|_| corrupt("trie reference must be empty or 32 bytes"))?;
        return Ok(Decoded {
            checked_hint: None,
            node: Node::Hash(hash),
            canonical: Vec::new(),
        });
    }
    match rlp.item_count().map_err(corrupt)? {
        16 => {
            let mut children = empty_children();
            let mut canonical = RlpStream::new_list(17);
            let mut child_prefix = prefix.to_vec();
            child_prefix.push(0);
            for (nibble, child) in (0_u8..).zip(&mut children) {
                child_prefix[prefix.len()] = nibble;
                *child = decode_node(
                    store,
                    schema,
                    rlp.at(usize::from(nibble)).map_err(corrupt)?.as_raw(),
                    &child_prefix,
                )?
                .append_child(&mut canonical);
            }
            canonical.append_empty_data();
            Ok(Decoded {
                checked_hint: None,
                node: Node::Branch(Box::new(children)),
                canonical: canonical.out().to_vec(),
            })
        }
        1 | 2 => {
            let compact = rlp.at(0).map_err(corrupt)?.data().map_err(corrupt)?;
            let (terminal, part) = decode_compact(compact)?;
            if terminal {
                let full = [prefix, &part].concat();
                if full.len() != 64 {
                    return Err(corrupt("leaf path is not 32 bytes"));
                }
                let key = nibbles_to_bytes(&full)?;
                let value = store
                    .value(key)?
                    .ok_or_else(|| corrupt("trie leaf has no selected version value"))?;
                if value.is_empty() {
                    return Err(corrupt("trie leaf selects a tombstone"));
                }
                let count = rlp.item_count().map_err(corrupt)?;
                let content = if count == 2 {
                    rlp.at(1).map_err(corrupt)?.data().map_err(corrupt)?
                } else {
                    &[]
                };
                if !content.is_empty() && content.len() != 32 && content.len() > 8 {
                    return Err(corrupt("physical leaf has invalid inline value width"));
                }
                if !content.is_empty() && content.len() <= 8 && content != value {
                    return Err(corrupt("physical inline leaf and version value differ"));
                }
                let canonical = schema.canonical_leaf(compact, &value)?;
                let checked_hint = (content.len() == 32).then(|| keccak256(&canonical));
                if checked_hint.is_some_and(|hash| hash.as_slice() != content) {
                    return Err(corrupt("physical leaf hash hint differs from its value"));
                }
                Ok(Decoded {
                    checked_hint,
                    node: Node::Leaf { part, value },
                    canonical,
                })
            } else {
                if rlp.item_count().map_err(corrupt)? != 2 || part.is_empty() {
                    return Err(corrupt("invalid physical extension"));
                }
                let child_prefix = [prefix, &part].concat();
                let child = decode_node(
                    store,
                    schema,
                    rlp.at(1).map_err(corrupt)?.as_raw(),
                    &child_prefix,
                )?;
                let mut canonical = RlpStream::new_list(2);
                canonical.append(&compact);
                let child = child.append_child(&mut canonical);
                Ok(Decoded {
                    checked_hint: None,
                    node: Node::Extension {
                        part,
                        child: Box::new(child),
                    },
                    canonical: canonical.out().to_vec(),
                })
            }
        }
        _ => Err(corrupt("invalid physical trie node arity")),
    }
}

pub(super) fn encode_node(
    schema: TrieSchema,
    node: &Node,
    is_root: bool,
    writes: &mut Vec<([u8; 32], Vec<u8>)>,
) -> Result<Encoded, ConcreteReadError> {
    match node {
        Node::Empty => Ok(Encoded {
            canonical_field: vec![0x80],
            physical_field: vec![0x80],
            hash: None,
        }),
        Node::Hash(hash) => {
            let field = rlp::encode(&hash.as_slice()).to_vec();
            Ok(Encoded {
                canonical_field: field.clone(),
                physical_field: field,
                hash: Some(*hash),
            })
        }
        Node::Leaf { part, value } => {
            let compact = encode_compact(part, true);
            let canonical = schema.canonical_leaf(&compact, value)?;
            let hash = (is_root || canonical.len() >= 32).then(|| keccak256(&canonical));
            let mut physical = RlpStream::new_list(if hash.is_some() || value.len() <= 8 {
                2
            } else {
                1
            });
            physical.append(&compact.as_slice());
            if let Some(hash) = hash {
                physical.append(&hash.as_slice());
            } else if value.len() <= 8 {
                physical.append(&value.as_slice());
            }
            let physical = physical.out().to_vec();
            if is_root {
                writes.push((hash.expect("root is hashed"), physical.clone()));
            }
            Ok(Encoded {
                canonical_field: hash
                    .map(|hash| rlp::encode(&hash.as_slice()).to_vec())
                    .unwrap_or_else(|| canonical.clone()),
                physical_field: physical,
                hash,
            })
        }
        Node::Extension { part, child } => {
            let child = encode_node(schema, child, false, writes)?;
            let compact = encode_compact(part, false);
            let mut canonical = RlpStream::new_list(2);
            canonical.append(&compact.as_slice());
            canonical.append_raw(&child.canonical_field, 1);
            let canonical = canonical.out().to_vec();
            let hash = (is_root || canonical.len() >= 32).then(|| keccak256(&canonical));
            let mut physical = RlpStream::new_list(2);
            physical.append(&compact.as_slice());
            physical.append_raw(&child.physical_field, 1);
            let physical = physical.out().to_vec();
            if is_root {
                writes.push((hash.expect("root is hashed"), physical.clone()));
            }
            Ok(Encoded {
                canonical_field: hash
                    .map(|hash| rlp::encode(&hash.as_slice()).to_vec())
                    .unwrap_or_else(|| canonical.clone()),
                physical_field: physical,
                hash,
            })
        }
        Node::Branch(children) => {
            let mut canonical = RlpStream::new_list(17);
            let mut physical = RlpStream::new_list(16);
            for child in children.iter() {
                match child {
                    Node::Empty => {
                        canonical.append_empty_data();
                        physical.append_empty_data();
                    }
                    Node::Hash(hash) => {
                        canonical.append(&hash.as_slice());
                        physical.append(&hash.as_slice());
                    }
                    _ => {
                        let child = encode_node(schema, child, false, writes)?;
                        canonical.append_raw(&child.canonical_field, 1);
                        physical.append_raw(&child.physical_field, 1);
                    }
                }
            }
            canonical.append_empty_data();
            let canonical = canonical.out().to_vec();
            let physical = physical.out().to_vec();
            let hash = (is_root || canonical.len() >= 32).then(|| keccak256(&canonical));
            if let Some(hash) = hash {
                writes.push((hash, physical.clone()));
            }
            let physical_field = match (hash, is_root) {
                (Some(hash), false) => rlp::encode(&hash.as_slice()).to_vec(),
                _ => physical,
            };
            Ok(Encoded {
                canonical_field: hash
                    .map(|hash| rlp::encode(&hash.as_slice()).to_vec())
                    .unwrap_or_else(|| canonical.clone()),
                physical_field,
                hash,
            })
        }
    }
}

pub(super) fn exact_rlp(bytes: &[u8]) -> Result<Rlp<'_>, ConcreteReadError> {
    let rlp = Rlp::new(bytes);
    if rlp.payload_info().map_err(corrupt)?.total() != bytes.len() {
        return Err(corrupt("physical trie node has trailing bytes"));
    }
    Ok(rlp)
}
