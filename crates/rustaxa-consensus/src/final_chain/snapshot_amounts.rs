//! Retains historical token and reward-index encodings for persisted snapshot rows.

use super::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum StoredDposTokenAmountEncoding {
    Fixed32,
    Minimal,
}

/// A persisted fungible DPoS token amount with its snapshot byte provenance.
///
/// Principal, custody, commission-pool, and delegator-pool rows share this
/// representation because they carry the same token semantics and historical
/// fixed-width-versus-minimal encoding contract. Exact valid encodings survive
/// untouched snapshot round trips. Arithmetic mutations replace the value with
/// its canonical encoding, while registration retains the legacy fixed-width
/// ABI value it persists; malformed bytes fail before state installation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct StoredDposTokenAmount {
    pub(super) amount: DposTokenAmount,
    pub(super) encoding: StoredDposTokenAmountEncoding,
}

impl StoredDposTokenAmount {
    pub(super) fn from_snapshot_bytes(bytes: &[u8], field: &str) -> Result<Self, anyhow::Error> {
        anyhow::ensure!(
            bytes.len() <= 32,
            "FINAL_CHAIN_DPOS_STORED_AMOUNT_EXCEEDS_U256: field={field} bytes={}",
            bytes.len()
        );
        if bytes.len() < 32 {
            anyhow::ensure!(
                bytes.first() != Some(&0),
                "FINAL_CHAIN_DPOS_STORED_AMOUNT_SHORT_LEADING_ZERO: field={field} bytes={}",
                bytes.len()
            );
        }
        Ok(Self {
            amount: DposTokenAmount::try_from_be_slice(bytes)
                .map_err(|error| anyhow::anyhow!(error))?,
            encoding: if bytes.len() == 32 {
                StoredDposTokenAmountEncoding::Fixed32
            } else {
                StoredDposTokenAmountEncoding::Minimal
            },
        })
    }

    pub(super) fn canonical_after_mutation(amount: DposTokenAmount) -> Self {
        let fixed = amount.to_fixed_be_bytes();
        let first = fixed.iter().position(|byte| *byte != 0).unwrap_or(32);
        Self {
            amount,
            encoding: if first == 0 {
                StoredDposTokenAmountEncoding::Fixed32
            } else {
                StoredDposTokenAmountEncoding::Minimal
            },
        }
    }

    pub(super) fn canonical_u256_after_mutation(amount: U256) -> Self {
        Self::canonical_after_mutation(DposTokenAmount::from(amount))
    }

    pub(super) fn amount(&self) -> DposTokenAmount {
        self.amount
    }

    pub(super) fn as_u256(&self) -> U256 {
        self.amount.as_u256()
    }

    pub(super) fn is_zero(&self) -> bool {
        self.amount.is_zero()
    }

    pub(super) fn persisted_len(&self) -> usize {
        match self.encoding {
            StoredDposTokenAmountEncoding::Fixed32 => 32,
            StoredDposTokenAmountEncoding::Minimal => {
                let fixed = self.amount.to_fixed_be_bytes();
                fixed
                    .iter()
                    .position(|byte| *byte != 0)
                    .map_or(0, |first| 32 - first)
            }
        }
    }

    pub(super) fn to_snapshot_bytes(&self) -> Vec<u8> {
        let fixed = self.amount.to_fixed_be_bytes();
        if self.encoding == StoredDposTokenAmountEncoding::Fixed32 {
            return fixed.to_vec();
        }
        let first = fixed.iter().position(|byte| *byte != 0).unwrap_or(32);
        fixed[first..].to_vec()
    }
}

impl Default for StoredDposTokenAmount {
    fn default() -> Self {
        Self::canonical_after_mutation(DposTokenAmount::zero())
    }
}

/// Persistence wrapper for a consensus reward index compatibility mirror.
///
/// `DposRewardIndex` owns arithmetic and canonical graph encoding. Legacy
/// snapshot slots 11 and 12 historically accepted arbitrary-width byte strings,
/// including leading-zero padding. Retaining only the original length is enough
/// to reproduce those bytes exactly while keeping representation provenance out
/// of the mathematical type. A mutated row is always replaced canonically.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct StoredDposRewardIndex {
    pub(super) index: DposRewardIndex,
    pub(super) persisted_len: usize,
}

impl StoredDposRewardIndex {
    pub(super) fn from_snapshot_bytes(bytes: &[u8]) -> Self {
        Self {
            index: DposRewardIndex::from(BigUint::from_bytes_be(bytes)),
            persisted_len: bytes.len(),
        }
    }

    pub(super) fn canonical_after_mutation(index: DposRewardIndex) -> Self {
        let persisted_len = index.to_canonical_bytes().len();
        Self {
            index,
            persisted_len,
        }
    }

    pub(super) fn to_snapshot_bytes(&self) -> Vec<u8> {
        let canonical = self.index.to_canonical_bytes();
        debug_assert!(self.persisted_len >= canonical.len());
        let mut bytes = vec![0_u8; self.persisted_len.saturating_sub(canonical.len())];
        bytes.extend_from_slice(&canonical);
        bytes
    }
}

impl From<Vec<u8>> for StoredDposRewardIndex {
    fn from(bytes: Vec<u8>) -> Self {
        Self::from_snapshot_bytes(&bytes)
    }
}

impl PartialEq<Vec<u8>> for StoredDposRewardIndex {
    fn eq(&self, other: &Vec<u8>) -> bool {
        self.to_snapshot_bytes() == *other
    }
}
