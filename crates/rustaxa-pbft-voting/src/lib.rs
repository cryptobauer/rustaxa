//! Build and inspect signed PBFT votes and calculate sortition weights.
//! Callers supply canonical bytes, signatures, VRF proofs and stake facts.
//! Validation reports the decision and when the caller should record a replay marker.

use anyhow::{Result, anyhow};

pub mod generation;
pub mod payload;
pub mod validation;

/// The vote kind stored in legacy PBFT data and exposed by native query APIs.
///
/// Values 0 through 4 have fixed wire meanings. Zero denotes an invalid vote.
/// Conversion from any other byte returns an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum PbftVoteType {
    Invalid = 0,
    Propose = 1,
    Soft = 2,
    Cert = 3,
    Next = 4,
}

impl PbftVoteType {
    /// Returns the kind for a PBFT step. Every step after certification is a next vote.
    const fn from_step(step: u64) -> Self {
        match step {
            0 => Self::Invalid,
            1 => Self::Propose,
            2 => Self::Soft,
            3 => Self::Cert,
            _ => Self::Next,
        }
    }
}

impl TryFrom<u8> for PbftVoteType {
    type Error = anyhow::Error;

    fn try_from(value: u8) -> Result<Self> {
        match value {
            0 => Ok(Self::Invalid),
            1 => Ok(Self::Propose),
            2 => Ok(Self::Soft),
            3 => Ok(Self::Cert),
            4 => Ok(Self::Next),
            _ => Err(anyhow!("unsupported PBFT vote type value: {value}")),
        }
    }
}

impl From<PbftVoteType> for u8 {
    fn from(value: PbftVoteType) -> Self {
        value as u8
    }
}

#[cfg(test)]
mod test_keys {
    pub(super) const NODE_SECRET: [u8; 32] = [0x42; 32];
    pub(super) const VRF_SECRET: [u8; 64] = [
        0x90, 0xf5, 0x9a, 0x7e, 0xe7, 0xa3, 0x92, 0xc8, 0x11, 0xc5, 0xd2, 0x99, 0xb5, 0x57, 0xa4,
        0xe0, 0x9e, 0x61, 0x0d, 0xe7, 0xd1, 0x09, 0xd6, 0xb3, 0xfc, 0xb1, 0x9a, 0xb8, 0xd5, 0x1c,
        0x9a, 0x0d, 0x93, 0x1f, 0x5e, 0x7d, 0xb0, 0x7c, 0x99, 0x69, 0xe4, 0x38, 0xdb, 0x7e, 0x28,
        0x7e, 0xab, 0xba, 0xac, 0xa4, 0x9c, 0xa4, 0x14, 0xf5, 0xf3, 0xa4, 0x02, 0xea, 0x69, 0x97,
        0xad, 0xe4, 0x00, 0x81,
    ];
}

#[cfg(test)]
mod tests {
    use super::PbftVoteType;

    #[test]
    fn vote_kind_preserves_legacy_byte_values() {
        let kinds = [
            PbftVoteType::Invalid,
            PbftVoteType::Propose,
            PbftVoteType::Soft,
            PbftVoteType::Cert,
            PbftVoteType::Next,
        ];
        for byte in u8::MIN..=u8::MAX {
            match kinds.get(usize::from(byte)) {
                Some(&kind) => {
                    assert_eq!(PbftVoteType::try_from(byte).unwrap(), kind);
                    assert_eq!(u8::from(kind), byte);
                }
                None => assert!(PbftVoteType::try_from(byte).is_err()),
            }
        }
    }
}
