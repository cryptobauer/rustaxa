//! Canonical bytes or the digest of a node that cannot be embedded.

use super::super::witness_rlp::Part;
use super::Cow;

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
