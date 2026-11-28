//! Account balances, nonces, and account records used by FinalChain.

use ethereum_types::U256;
use num_bigint::BigUint;
use std::cmp::Ordering;

#[derive(Clone, Debug, Eq, PartialEq)]
enum FinalChainAccountBalanceEncoding {
    Fixed32,
    Minimal,
}

/// FinalChain account balance with byte-encoding provenance preserved.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FinalChainAccountBalance {
    value: U256,
    encoding: FinalChainAccountBalanceEncoding,
}
impl FinalChainAccountBalance {
    /// Decodes the exact 32-byte C++ genesis representation.
    pub fn from_cpp_genesis_bytes(bytes: &[u8]) -> anyhow::Result<Self> {
        anyhow::ensure!(
            bytes.len() == 32,
            "FINAL_CHAIN_GENESIS_BALANCE_REQUIRES_FIXED32"
        );
        Ok(Self {
            value: U256::from_big_endian(bytes),
            encoding: FinalChainAccountBalanceEncoding::Fixed32,
        })
    }
    /// Decodes persisted bytes while retaining fixed or canonical-minimal provenance.
    pub fn from_snapshot_bytes(bytes: &[u8]) -> anyhow::Result<Self> {
        anyhow::ensure!(
            bytes.len() <= 32,
            "FINAL_CHAIN_ACCOUNT_BALANCE_EXCEEDS_U256"
        );
        if bytes.len() < 32 {
            anyhow::ensure!(
                bytes.first() != Some(&0),
                "FINAL_CHAIN_ACCOUNT_BALANCE_SHORT_LEADING_ZERO"
            );
        }
        Ok(Self {
            value: U256::from_big_endian(bytes),
            encoding: if bytes.len() == 32 {
                FinalChainAccountBalanceEncoding::Fixed32
            } else {
                FinalChainAccountBalanceEncoding::Minimal
            },
        })
    }
    /// Creates a new account balance using canonical minimal snapshot encoding.
    pub fn new_account(value: U256) -> Self {
        Self {
            value,
            encoding: FinalChainAccountBalanceEncoding::Minimal,
        }
    }
    /// Creates a new zero-balance account using canonical minimal encoding.
    pub fn zero_new() -> Self {
        Self::new_account(U256::zero())
    }
    /// Borrows the numeric balance.
    pub const fn as_u256(&self) -> &U256 {
        &self.value
    }
    /// Consumes the balance and returns its numeric value.
    pub const fn into_u256(self) -> U256 {
        self.value
    }
    /// Reports whether the balance is zero.
    pub fn is_zero(&self) -> bool {
        self.value.is_zero()
    }
    /// Re-emits the exact fixed/minimal snapshot representation.
    pub fn to_snapshot_bytes(&self) -> Vec<u8> {
        let fixed = self.value.to_big_endian();
        if self.encoding == FinalChainAccountBalanceEncoding::Fixed32 {
            return fixed.to_vec();
        }
        let first = fixed.iter().position(|byte| *byte != 0).unwrap_or(32);
        fixed[first..].to_vec()
    }
    /// Replaces the balance after mutation and canonicalizes it as minimal.
    pub fn replace_after_mutation(&mut self, value: U256) {
        self.value = value;
        self.encoding = FinalChainAccountBalanceEncoding::Minimal;
    }
    /// Adds on success, canonicalizing the result; overflow leaves the balance unchanged.
    pub fn checked_add(&mut self, delta: U256) -> bool {
        let Some(value) = self.value.checked_add(delta) else {
            return false;
        };
        self.replace_after_mutation(value);
        true
    }
    /// Subtracts on success, canonicalizing the result; underflow leaves the balance unchanged.
    pub fn checked_sub(&mut self, delta: U256) -> bool {
        let Some(value) = self.value.checked_sub(delta) else {
            return false;
        };
        self.replace_after_mutation(value);
        true
    }
    /// Compares numeric values without considering encoding provenance.
    pub fn same_value(&self, other: &Self) -> bool {
        self.value == other.value
    }
}

/// Canonical arbitrary-width FinalChain account/transaction nonce.
///
/// Nonces are encoded as minimal unsigned big-endian bytes: zero is the empty
/// byte string and non-zero values may not begin with `0`. This keeps existing
/// RLP snapshots byte-identical for values representable by `u64`, while also
/// preserving account state above the EVM `u256` range.
#[repr(transparent)]
#[derive(Clone, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct FinalChainNonce(BigUint);

impl FinalChainNonce {
    /// Returns the zero nonce.
    pub fn zero() -> Self {
        Self(BigUint::default())
    }

    /// Constructs a nonce from a machine-width value.
    pub fn from_u64(value: u64) -> Self {
        Self(BigUint::from(value))
    }

    /// Decodes canonical minimal big-endian bytes. Empty bytes represent zero.
    pub fn from_bytes(bytes: &[u8]) -> anyhow::Result<Self> {
        if bytes.first() == Some(&0) {
            anyhow::bail!("non-canonical FinalChain nonce with leading zero")
        }
        Ok(Self(BigUint::from_bytes_be(bytes)))
    }

    /// Returns canonical minimal big-endian bytes. Zero is encoded as empty.
    pub fn to_bytes(&self) -> Vec<u8> {
        if self.is_zero() {
            Vec::new()
        } else {
            self.0.to_bytes_be()
        }
    }

    /// Returns the nonce as `u64`, or `None` when it does not fit.
    pub fn as_u64(&self) -> Option<u64> {
        self.0.clone().try_into().ok()
    }

    /// Returns the successor nonce. Big integer growth is unbounded.
    pub fn next(&self) -> Self {
        Self(&self.0 + BigUint::from(1u8))
    }

    /// Returns whether this nonce is zero.
    pub fn is_zero(&self) -> bool {
        self.0 == BigUint::default()
    }
}

impl From<u64> for FinalChainNonce {
    fn from(value: u64) -> Self {
        Self::from_u64(value)
    }
}

impl PartialEq<u64> for FinalChainNonce {
    fn eq(&self, other: &u64) -> bool {
        self.0 == BigUint::from(*other)
    }
}

impl PartialOrd<u64> for FinalChainNonce {
    fn partial_cmp(&self, other: &u64) -> Option<Ordering> {
        Some(self.0.cmp(&BigUint::from(*other)))
    }
}

/// Genesis account input passed from C++ configuration into the Rust final-chain domain.
///
/// Balances are stored as big-endian unsigned integer bytes so bridge code can
/// preserve the exact C++ `u256` representation without assigning numeric
/// semantics at the FFI boundary.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GenesisAccount {
    /// Account address bytes in canonical Ethereum/Taraxa address order.
    pub address: [u8; 20],
    /// Initial account balance as an unsigned big-endian integer byte string.
    pub balance: FinalChainAccountBalance,
}

/// Final-chain account view returned to C++ callers through the bridge.
///
/// This is intentionally a data carrier rather than an EVM account object. It
/// represents the fields currently needed by Rust-enabled DAG and final-chain
/// tests while keeping storage roots, code hashes, and balances byte-exact.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Account {
    /// Account nonce.
    pub nonce: FinalChainNonce,
    /// Account balance as an unsigned big-endian integer byte string.
    pub balance: FinalChainAccountBalance,
    /// State storage root hash bytes.
    pub storage_root_hash: [u8; 32],
    /// Contract code hash bytes.
    pub code_hash: [u8; 32],
    /// Contract code size in bytes.
    pub code_size: u64,
}

#[cfg(test)]
mod nonce_tests {
    use super::FinalChainNonce;

    #[test]
    fn nonce_encoding_is_minimal_and_unbounded() {
        assert_eq!(FinalChainNonce::zero().to_bytes(), Vec::<u8>::new());
        assert_eq!(
            FinalChainNonce::from_bytes(&[]).unwrap(),
            FinalChainNonce::zero()
        );
        assert!(FinalChainNonce::from_bytes(&[0]).is_err());
        assert_eq!(
            FinalChainNonce::from_u64(u64::MAX).to_bytes(),
            u64::MAX.to_be_bytes()
        );
        let max_u256 = vec![0xff; 32];
        let nonce = FinalChainNonce::from_bytes(&max_u256).unwrap();
        assert_eq!(nonce.to_bytes(), max_u256);
        assert_eq!(
            nonce.next().to_bytes(),
            vec![1].into_iter().chain([0u8; 32]).collect::<Vec<_>>()
        );
        assert!(nonce.as_u64().is_none());
    }

    #[test]
    fn nonce_preserves_legacy_u64_ordering() {
        let nonce = FinalChainNonce::from_u64(7);
        assert_eq!(nonce, 7);
        assert!(nonce > 6);
        assert!(nonce < 8);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_balance_preserves_provenance_and_canonicalizes_mutations() {
        let mut fixed = [0; 32];
        fixed[31] = 7;
        let mut balance = FinalChainAccountBalance::from_cpp_genesis_bytes(&fixed).unwrap();
        assert_eq!(balance.to_snapshot_bytes(), fixed);
        let minimal = FinalChainAccountBalance::from_snapshot_bytes(&[7]).unwrap();
        assert!(balance.same_value(&minimal));
        balance.replace_after_mutation(U256::from(7));
        assert_eq!(balance.to_snapshot_bytes(), vec![7]);
        assert!(balance.checked_add(U256::zero()));
        assert_eq!(balance.to_snapshot_bytes(), vec![7]);
        assert!(balance.checked_sub(U256::from(7)));
        assert!(balance.to_snapshot_bytes().is_empty());
    }

    #[test]
    fn account_balance_rejects_invalid_encodings_and_preserves_failed_mutation() {
        assert_eq!(
            FinalChainAccountBalance::from_cpp_genesis_bytes(&[0; 31])
                .unwrap_err()
                .to_string(),
            "FINAL_CHAIN_GENESIS_BALANCE_REQUIRES_FIXED32"
        );
        assert_eq!(
            FinalChainAccountBalance::from_snapshot_bytes(&[0])
                .unwrap_err()
                .to_string(),
            "FINAL_CHAIN_ACCOUNT_BALANCE_SHORT_LEADING_ZERO"
        );
        assert_eq!(
            FinalChainAccountBalance::from_snapshot_bytes(&[1; 33])
                .unwrap_err()
                .to_string(),
            "FINAL_CHAIN_ACCOUNT_BALANCE_EXCEEDS_U256"
        );
        let mut maximum = FinalChainAccountBalance::new_account(U256::MAX);
        let before = maximum.to_snapshot_bytes();
        assert!(!maximum.checked_add(U256::one()));
        assert_eq!(maximum.to_snapshot_bytes(), before);
        let mut zero = FinalChainAccountBalance::zero_new();
        assert!(!zero.checked_sub(U256::one()));
        assert!(zero.to_snapshot_bytes().is_empty());
    }
}
