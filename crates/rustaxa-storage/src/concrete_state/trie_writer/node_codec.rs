//! Authentication and encoding of persisted trie nodes.

use super::super::physical_node::Canonical;
use super::super::witness_rlp::{Part, list};
use super::*;

struct Decoded {
    node: Node,
    canonical: Canonical<'static>,
}
impl Decoded {
    fn append_child(self, parent: &mut RlpStream) -> Node {
        match (&self.node, &self.canonical) {
            (Node::Empty, _) => {
                parent.append_empty_data();
            }
            (Node::Hash(hash), _) | (_, Canonical::Hash(hash)) => {
                parent.append(&hash.as_slice());
            }
            (_, Canonical::Raw(bytes)) if bytes.len() >= 32 => {
                parent.append(&keccak256(bytes).as_slice());
            }
            (_, Canonical::Raw(bytes)) => {
                parent.append_raw(bytes, 1);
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
        .node(node_column, &hash)?
        .ok_or_else(|| corrupt("missing content-addressed trie node"))?;
    if !exact_rlp(&raw)?.is_list() {
        return Err(corrupt("content-addressed trie node row must be a list"));
    }
    let decoded = decode_node(store, schema, &raw, prefix)?;
    let projection = match schema {
        TrieSchema::Account => store.projection(),
        TrieSchema::Storage => None,
    };
    if !decoded.canonical.matches_hash(&hash, projection, keccak256) {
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
    if let (TrieSchema::Account, Some(cache)) = (schema, store.projection())
        && let Some(leaf) = cache.parsed_leaf(raw, prefix)
    {
        let compact = leaf.compact();
        let mut part = LeafPath {
            bytes: [0; 33],
            len: u8::try_from(compact.len()).expect("checked leaf width"),
        };
        part.bytes[..compact.len()].copy_from_slice(compact);
        return decode_leaf(store, schema, part, leaf.key, || Ok(&leaf.hint));
    }
    let rlp = exact_rlp(raw)?;
    if !rlp.is_list() {
        let data = rlp.data().map_err(corrupt)?;
        if data.is_empty() {
            return Ok(Decoded {
                node: Node::Empty,
                canonical: Vec::new().into(),
            });
        }
        let hash = data
            .try_into()
            .map_err(|_| corrupt("trie reference must be empty or 32 bytes"))?;
        return Ok(Decoded {
            node: Node::Hash(hash),
            canonical: Vec::new().into(),
        });
    }
    let fields = super::super::witness_rlp::branch_fields(&rlp);
    let count = match &fields {
        Some(_) => 16,
        None => rlp.item_count().map_err(corrupt)?,
    };
    match count {
        16 => {
            if prefix.len() >= 64 {
                return Err(corrupt("physical branch extends past a complete key"));
            }
            if let Some(branch) = super::super::witness_rlp::HashBranch::parse(&rlp) {
                let children = branch
                    .children
                    .map(|hash| hash.map_or(Node::Empty, |h| Node::Hash(*h)));
                return Ok(Decoded {
                    node: Node::Branch(Box::new(children)),
                    canonical: branch.canonical()?.into(),
                });
            }
            let mut children = empty_children();
            let mut canonical = RlpStream::new_list(17);
            let mut child_prefix = Vec::with_capacity(prefix.len() + 1);
            child_prefix.extend_from_slice(prefix);
            child_prefix.push(0);
            for (nibble, child) in (0_u8..).zip(&mut children) {
                let field = match &fields {
                    Some(fields) => fields[usize::from(nibble)],
                    None => rlp.at(usize::from(nibble)).map_err(corrupt)?.as_raw(),
                };
                // Only exact empty and hash fields can enter the parent unchanged.
                // Embedded nodes still need their path, selected value and hint checks.
                match field {
                    [0x80] => {
                        canonical.append_empty_data();
                    }
                    [0xa0, bytes @ ..] if bytes.len() == 32 => {
                        *child = Node::Hash(bytes.try_into().expect("checked hash width"));
                        canonical.append_raw(field, 1);
                    }
                    _ => {
                        child_prefix[prefix.len()] = nibble;
                        *child = decode_node(store, schema, field, &child_prefix)?
                            .append_child(&mut canonical);
                    }
                }
            }
            canonical.append_empty_data();
            Ok(Decoded {
                node: Node::Branch(Box::new(children)),
                canonical: canonical.out().to_vec().into(),
            })
        }
        1 | 2 => {
            let compact = rlp.at(0).map_err(corrupt)?.data().map_err(corrupt)?;
            let (terminal, odd) = compact_flags(compact)?;
            if terminal {
                let width = (compact.len() - 1) * 2 + usize::from(odd);
                if prefix.len().checked_add(width) != Some(64) {
                    return Err(corrupt("leaf path is not 32 bytes"));
                }
                let mut part = LeafPath {
                    bytes: [0; 33],
                    len: u8::try_from(compact.len()).expect("checked leaf width"),
                };
                part.bytes[..compact.len()].copy_from_slice(compact);
                let mut full = [0; 64];
                full[..prefix.len()].copy_from_slice(prefix);
                full[prefix.len()..].copy_from_slice(part.expand(&mut [0; 64]));
                let key = nibbles_to_bytes(&full)?;
                decode_leaf(store, schema, part, key, || {
                    if rlp.item_count().map_err(corrupt)? == 2 {
                        rlp.at(1).map_err(corrupt)?.data().map_err(corrupt)
                    } else {
                        Ok(&[])
                    }
                })
            } else {
                let part = expand_compact(compact, odd);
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
                    node: Node::Extension {
                        part,
                        child: Box::new(child),
                    },
                    canonical: canonical.out().to_vec().into(),
                })
            }
        }
        _ => Err(corrupt("invalid physical trie node arity")),
    }
}

fn decode_leaf<'a, S: TrieWriteStore>(
    store: &S,
    schema: TrieSchema,
    part: LeafPath,
    key: [u8; 32],
    content: impl FnOnce() -> Result<&'a [u8], ConcreteReadError>,
) -> Result<Decoded, ConcreteReadError> {
    let compact = part.compact();
    let value = store
        .value(key)?
        .ok_or_else(|| corrupt("trie leaf has no selected version value"))?;
    if value.is_empty() {
        return Err(corrupt("trie leaf selects a tombstone"));
    }
    let content = content()?;
    if !content.is_empty() && content.len() != 32 && content.len() > 8 {
        return Err(corrupt("physical leaf has invalid inline value width"));
    }
    if !content.is_empty() && content.len() <= 8 && content != value {
        return Err(corrupt("physical inline leaf and version value differ"));
    }
    let canonical = if content.len() == 32 {
        let (inline, hash) =
            if let (TrieSchema::Account, Some(cache)) = (schema, store.projection()) {
                cache.account_leaf(compact, &value)?
            } else {
                let bytes = schema.canonical_leaf(compact, &value)?;
                let hash = keccak256(&bytes);
                ((bytes.len() < 32).then_some(bytes), hash)
            };
        if hash.as_slice() != content {
            return Err(corrupt("physical leaf hash hint differs from its value"));
        }
        inline.map_or(Canonical::Hash(hash), Canonical::from)
    } else {
        schema.canonical_leaf(compact, &value)?.into()
    };
    Ok(Decoded {
        node: Node::Leaf {
            part,
            value: value.into_boxed_slice(),
        },
        canonical,
    })
}

impl Encoded {
    pub(super) fn canonical(&self) -> Part<'_> {
        match self {
            Self::Empty => Part::Data(&[]),
            Self::Short { hash, .. } | Self::Reference(hash) => Part::Data(hash),
            Self::Inline { canonical, .. } => Part::Raw(canonical),
        }
    }

    pub(super) fn physical(&self) -> Part<'_> {
        match self {
            Self::Inline { physical, .. } | Self::Short { physical, .. } => Part::Raw(physical),
            _ => self.canonical(),
        }
    }
}

pub(super) fn encode_node(
    projection: Option<&ProjectionBranches>,
    schema: TrieSchema,
    node: &Node,
    is_root: bool,
    writes: &mut Vec<([u8; 32], Vec<u8>)>,
) -> Result<Encoded, ConcreteReadError> {
    use Part::Data;

    match node {
        Node::Empty => Ok(Encoded::Empty),
        Node::Hash(hash) => Ok(Encoded::Reference(*hash)),
        Node::Leaf { part, value } => {
            let compact = part.compact();
            let (canonical, hash) = if let (TrieSchema::Account, Some(cache)) = (schema, projection)
            {
                let (inline, digest) = cache.account_leaf(compact, value)?;
                let hash = (is_root || inline.is_none()).then_some(digest);
                (inline.unwrap_or_default(), hash)
            } else {
                let canonical = schema.canonical_leaf(compact, value)?;
                let hash = (is_root || canonical.len() >= 32).then(|| keccak256(&canonical));
                (canonical, hash)
            };
            let physical = match &hash {
                Some(hash) => list(&[Data(compact), Data(hash)])?,
                None if value.len() <= 8 => list(&[Data(compact), Data(value)])?,
                None => list(&[Data(compact)])?,
            };
            Ok(short_node(canonical, physical, hash, is_root, writes))
        }
        Node::Extension { part, child } => {
            let child = encode_node(projection, schema, child, false, writes)?;
            let mut buffer = [0; 33];
            let compact = encode_compact(part, false, &mut buffer);
            let canonical = list(&[Data(&compact), child.canonical()])?;
            let hash = (is_root || canonical.len() >= 32).then(|| keccak256(&canonical));
            let physical = list(&[Data(&compact), child.physical()])?;
            Ok(short_node(canonical, physical, hash, is_root, writes))
        }
        Node::Branch(children) => {
            // Only expanded children need owned fields. Empty slots and existing
            // references can supply both lists directly.
            let mut expanded: [Option<Encoded>; 16] = std::array::from_fn(|_| None);
            for (slot, child) in expanded.iter_mut().zip(children.iter()) {
                if !matches!(child, Node::Empty | Node::Hash(_)) {
                    *slot = Some(encode_node(projection, schema, child, false, writes)?);
                }
            }
            let field = |i: usize, physical: bool| match (&children[i], &expanded[i]) {
                (Node::Hash(hash), _) => Data(hash),
                (_, Some(child)) if physical => child.physical(),
                (_, Some(child)) => child.canonical(),
                _ => Data(&[]),
            };
            let fields: [Part<'_>; 17] =
                std::array::from_fn(|i| if i == 16 { Data(&[]) } else { field(i, false) });
            let canonical = list(&fields)?;
            let fields: [Part<'_>; 16] = std::array::from_fn(|i| field(i, true));
            let physical = list(&fields)?;
            if !is_root && canonical.len() < 32 {
                return Ok(Encoded::Inline {
                    canonical,
                    physical,
                });
            }
            let hash = if let (TrieSchema::Account, Some(cache)) = (schema, projection) {
                cache.hash_branch(canonical)
            } else {
                keccak256(&canonical)
            };
            writes.push((hash, physical));
            Ok(Encoded::Reference(hash))
        }
    }
}

// Physical short nodes stay embedded in their parent even when the canonical
// child is a hash. Only a root needs its own content-addressed row.
fn short_node(
    canonical: Vec<u8>,
    physical: Vec<u8>,
    hash: Option<[u8; 32]>,
    is_root: bool,
    writes: &mut Vec<([u8; 32], Vec<u8>)>,
) -> Encoded {
    match hash {
        Some(hash) if is_root => {
            writes.push((hash, physical));
            Encoded::Reference(hash)
        }
        Some(hash) => Encoded::Short { hash, physical },
        None => Encoded::Inline {
            canonical,
            physical,
        },
    }
}

pub(super) fn exact_rlp(bytes: &[u8]) -> Result<Rlp<'_>, ConcreteReadError> {
    let rlp = Rlp::new(bytes);
    if rlp.payload_info().map_err(corrupt)?.total() != bytes.len() {
        return Err(corrupt("physical trie node has trailing bytes"));
    }
    Ok(rlp)
}
