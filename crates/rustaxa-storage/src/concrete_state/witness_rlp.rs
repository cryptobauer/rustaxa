//! Canonical RLP encoding for physical trie verification.

#![deny(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss
)]
use super::codec::corrupt;
use rustaxa_types::concrete_state::ConcreteReadError;

pub(crate) enum Part<'a> {
    Raw(&'a [u8]),
    Data(&'a [u8]),
}
fn length_prefix(payload: usize) -> Result<usize, ConcreteReadError> {
    if payload < 56 {
        Ok(1)
    } else {
        Ok(1 + (usize::BITS - payload.leading_zeros()).div_ceil(8) as usize)
    }
}
fn data_len(bytes: &[u8]) -> Result<usize, ConcreteReadError> {
    if bytes.len() == 1 && bytes[0] < 0x80 {
        Ok(1)
    } else {
        bytes
            .len()
            .checked_add(length_prefix(bytes.len())?)
            .ok_or_else(|| corrupt("canonical length overflow"))
    }
}
fn prefix(out: &mut Vec<u8>, length: usize, short: u8, long: u8) {
    if length < 56 {
        let length = u8::try_from(length).expect("short RLP payload is at most 55 bytes");
        out.push(short + length);
    } else {
        let raw = length.to_be_bytes();
        let first = raw.iter().position(|b| *b != 0).unwrap();
        let width = u8::try_from(raw.len() - first).expect("length field fits in a machine word");
        out.push(long + width);
        out.extend_from_slice(&raw[first..]);
    }
}
fn append_data(out: &mut Vec<u8>, bytes: &[u8]) {
    if bytes.len() != 1 || bytes[0] >= 0x80 {
        prefix(out, bytes.len(), 0x80, 0xb7);
    }
    out.extend_from_slice(bytes);
}
fn allocate(length: usize) -> Result<Vec<u8>, ConcreteReadError> {
    let mut out = Vec::new();
    out.try_reserve_exact(length)
        .map_err(|_| corrupt("canonical allocation failed"))?;
    Ok(out)
}
pub(crate) fn data(bytes: &[u8]) -> Result<Vec<u8>, ConcreteReadError> {
    let length = data_len(bytes)?;
    let mut out = allocate(length)?;
    append_data(&mut out, bytes);
    debug_assert_eq!(out.len(), length);
    Ok(out)
}
pub(crate) fn list(parts: &[Part<'_>]) -> Result<Vec<u8>, ConcreteReadError> {
    let payload = parts.iter().try_fold(0usize, |n, p| {
        n.checked_add(match p {
            Part::Raw(b) => b.len(),
            Part::Data(b) => data_len(b)?,
        })
        .ok_or_else(|| corrupt("canonical length overflow"))
    })?;
    let length = payload
        .checked_add(length_prefix(payload)?)
        .ok_or_else(|| corrupt("canonical length overflow"))?;
    let mut out = allocate(length)?;
    prefix(&mut out, payload, 0xc0, 0xf7);
    for part in parts {
        match part {
            Part::Raw(b) => out.extend_from_slice(b),
            Part::Data(b) => append_data(&mut out, b),
        }
    }
    debug_assert_eq!(out.len(), length);
    Ok(out)
}

// Split common branch fields once. The child decoders must still verify
// every embedded node. Unsupported fields use the original scalar path.
pub(super) fn branch_fields<'a>(node: &rlp::Rlp<'a>) -> Option<[&'a [u8]; 16]> {
    let info = node.payload_info().ok()?;
    if !node.is_list() || info.header_len.checked_add(info.value_len)? != node.as_raw().len() {
        return None;
    }
    let mut rest = node.as_raw().get(info.header_len..)?;
    let mut fields = [&[][..]; 16];
    for field in &mut fields {
        let width = match rest.first()? {
            0x80 => 1,
            0xa0 => 33,
            0xc0..=0xf7 => usize::from(rest[0] - 0xc0) + 1,
            0xf8..=0xff => {
                let info = rlp::Rlp::new(rest).payload_info().ok()?;
                info.header_len.checked_add(info.value_len)?
            }
            _ => return None,
        };
        (*field, rest) = rest.split_at_checked(width)?;
    }
    rest.is_empty().then_some(fields)
}

/// A physical branch whose fields need no conversion to canonical references.
/// Embedded nodes must use the full path and version checks.
pub(super) struct HashBranch<'a> {
    payload: &'a [u8],
    pub(super) children: [Option<&'a [u8; 32]>; 16],
}

impl<'a> HashBranch<'a> {
    pub(super) fn parse(node: &rlp::Rlp<'a>) -> Option<Self> {
        if !node.is_list() {
            return None;
        }
        let info = node.payload_info().ok()?;
        if info.total() != node.as_raw().len() {
            return None;
        }
        let payload = node.as_raw().get(info.header_len..)?;
        let mut rest = payload;
        let mut children = [None; 16];
        for child in &mut children {
            match rest {
                [0x80, tail @ ..] => rest = tail,
                [0xa0, tail @ ..] => {
                    let (hash, tail) = tail.split_first_chunk::<32>()?;
                    *child = Some(hash);
                    rest = tail;
                }
                _ => return None,
            }
        }
        if !rest.is_empty() {
            return None;
        }
        Some(Self { payload, children })
    }
    pub(super) fn canonical(&self) -> Result<Vec<u8>, ConcreteReadError> {
        list(&[Part::Raw(self.payload), Part::Data(&[])])
    }
}

#[test]
fn hash_branch_requires_exact_fields_and_arity() {
    let parse = |b: &[u8]| HashBranch::parse(&rlp::Rlp::new(b)).is_some();
    let mut valid = vec![0xd0];
    valid.extend([0x80; 16]);
    assert!(parse(&valid));
    for b in [0, 0x81, 0xa0, 0xc0] {
        let mut bad = valid.clone();
        bad[16] = b;
        assert!(!parse(&bad));
    }
    valid.push(0x80);
    assert!(!parse(&valid));
    valid[0] = 0xd1;
    assert!(!parse(&valid));
    valid.truncate(16);
    valid[0] = 0xcf;
    assert!(!parse(&valid));
}

#[test]
fn mixed_fields_match_scalar_slices_and_reject_incomplete_branches() {
    use rlp::{Rlp, RlpStream};
    for n in [0, 1, 55, 56, 255, 256] {
        let mut stream = RlpStream::new_list(16);
        stream.append(&[7; 32].as_slice()).begin_list(n);
        for _ in 0..n {
            stream.append_empty_data();
        }
        for _ in 2..16 {
            stream.append_empty_data();
        }
        let mut raw = stream.out().to_vec();
        let node = Rlp::new(&raw);
        let fields = branch_fields(&node).unwrap();
        for (i, field) in fields.iter().enumerate() {
            assert_eq!(*field, node.at(i).unwrap().as_raw());
        }
        raw.push(0x80);
        assert!(branch_fields(&Rlp::new(&raw)).is_none());
    }
    for tail in [
        &[][..],
        &[0x80, 0x80],
        &[0xa0],
        &[0xf8, 1, 0x80],
        &[0xff],
        &[0xc1],
    ] {
        let mut raw = vec![0xcf + u8::try_from(tail.len()).unwrap()];
        raw.extend([0x80; 15]);
        raw.extend_from_slice(tail);
        assert!(branch_fields(&Rlp::new(&raw)).is_none());
    }
    let raw = rlp::encode(&[0x80; 16].as_slice());
    assert!(branch_fields(&Rlp::new(&raw)).is_none());
}
