//! FinalChain gas, call results, and transaction and DAG inputs to finalization.

use super::{FinalChainBlockNumber, FinalChainNonce};
use ethereum_types::U256;

/// Gas quantity used throughout FinalChain execution and persistence.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct FinalChainGas(u64);
impl FinalChainGas {
    /// Zero gas.
    pub const ZERO: Self = Self(0);
    /// Wraps a gas quantity.
    pub const fn new(value: u64) -> Self {
        Self(value)
    }
    /// Returns the underlying gas quantity.
    pub const fn as_u64(self) -> u64 {
        self.0
    }
    /// Reports whether this quantity is zero.
    pub const fn is_zero(self) -> bool {
        self.0 == 0
    }
    /// Adds gas, returning `None` on overflow.
    pub const fn checked_add(self, rhs: Self) -> Option<Self> {
        match self.0.checked_add(rhs.0) {
            Some(value) => Some(Self(value)),
            None => None,
        }
    }
    /// Subtracts gas, returning `None` on underflow.
    pub const fn checked_sub(self, rhs: Self) -> Option<Self> {
        match self.0.checked_sub(rhs.0) {
            Some(value) => Some(Self(value)),
            None => None,
        }
    }
}
impl From<u64> for FinalChainGas {
    fn from(value: u64) -> Self {
        Self::new(value)
    }
}
impl From<FinalChainGas> for u64 {
    fn from(value: FinalChainGas) -> Self {
        value.as_u64()
    }
}
impl From<FinalChainGas> for U256 {
    fn from(value: FinalChainGas) -> Self {
        U256::from(value.as_u64())
    }
}

/// Error returned when a FinalChain gas price exceeds the EVM `u256` domain.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FinalChainGasPriceLengthError {
    actual: usize,
}

impl FinalChainGasPriceLengthError {
    /// Returns the rejected slice length.
    pub const fn actual(self) -> usize {
        self.actual
    }
}

impl std::fmt::Display for FinalChainGasPriceLengthError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "FinalChain gas price has {} bytes, expected at most 32",
            self.actual
        )
    }
}

impl std::error::Error for FinalChainGasPriceLengthError {}

/// Canonical `u256` gas price used by FinalChain execution boundaries.
///
/// Big-endian boundary inputs may contain zero through 32 bytes, including
/// leading zeroes. Fixed-width output is always exactly 32 bytes.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct FinalChainGasPrice(U256);

impl FinalChainGasPrice {
    /// Returns a zero gas price.
    pub fn zero() -> Self {
        Self(U256::zero())
    }
    /// Wraps a gas price already represented in the EVM integer domain.
    pub const fn from_u256(value: U256) -> Self {
        Self(value)
    }
    /// Decodes an exactly 32-byte big-endian gas price.
    pub fn from_be_bytes(bytes: [u8; 32]) -> Self {
        Self(U256::from_big_endian(&bytes))
    }
    /// Decodes zero through 32 big-endian bytes, rejecting wider values.
    pub fn try_from_be_slice(bytes: &[u8]) -> Result<Self, FinalChainGasPriceLengthError> {
        if bytes.len() > 32 {
            return Err(FinalChainGasPriceLengthError {
                actual: bytes.len(),
            });
        }
        Ok(Self(U256::from_big_endian(bytes)))
    }
    /// Returns the wrapped `u256` value.
    pub const fn as_u256(self) -> U256 {
        self.0
    }
    /// Consumes the gas price and returns its `u256` value.
    pub const fn into_u256(self) -> U256 {
        self.0
    }
    /// Encodes the gas price as exactly 32 big-endian bytes.
    pub fn to_fixed_be_bytes(self) -> [u8; 32] {
        self.0.to_big_endian()
    }
    /// Computes `gas_price * gas_used`, returning `None` on `u256` overflow.
    pub fn checked_fee(self, gas_used: FinalChainGas) -> Option<U256> {
        self.0.checked_mul(U256::from(gas_used.as_u64()))
    }
}

impl From<U256> for FinalChainGasPrice {
    fn from(value: U256) -> Self {
        Self::from_u256(value)
    }
}
impl From<FinalChainGasPrice> for U256 {
    fn from(value: FinalChainGasPrice) -> Self {
        value.into_u256()
    }
}
impl TryFrom<&[u8]> for FinalChainGasPrice {
    type Error = FinalChainGasPriceLengthError;
    fn try_from(bytes: &[u8]) -> Result<Self, Self::Error> {
        Self::try_from_be_slice(bytes)
    }
}

/// Error returned when a FinalChain transaction value exceeds `u256`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FinalChainTransactionValueLengthError {
    actual: usize,
}
impl FinalChainTransactionValueLengthError {
    /// Returns the rejected slice length.
    pub const fn actual(self) -> usize {
        self.actual
    }
}
impl std::fmt::Display for FinalChainTransactionValueLengthError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "FinalChain transaction value has {} bytes, expected at most 32",
            self.actual
        )
    }
}
impl std::error::Error for FinalChainTransactionValueLengthError {}

/// Canonical `u256` value transferred by a FinalChain transaction or call.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct FinalChainTransactionValue(U256);
impl FinalChainTransactionValue {
    /// Returns zero value.
    pub fn zero() -> Self {
        Self(U256::zero())
    }
    /// Wraps a value already represented as `u256`.
    pub const fn from_u256(value: U256) -> Self {
        Self(value)
    }
    /// Decodes zero through 32 big-endian bytes, including leading zeroes.
    pub fn try_from_be_slice(bytes: &[u8]) -> Result<Self, FinalChainTransactionValueLengthError> {
        if bytes.len() > 32 {
            return Err(FinalChainTransactionValueLengthError {
                actual: bytes.len(),
            });
        }
        Ok(Self(U256::from_big_endian(bytes)))
    }
    /// Reports whether the transferred value is zero.
    pub fn is_zero(self) -> bool {
        self.0.is_zero()
    }
    /// Returns the wrapped value.
    pub const fn as_u256(self) -> U256 {
        self.0
    }
    /// Consumes the wrapper and returns its value.
    pub const fn into_u256(self) -> U256 {
        self.0
    }
    /// Encodes exactly 32 big-endian bytes.
    pub fn to_fixed_be_bytes(self) -> [u8; 32] {
        self.0.to_big_endian()
    }
    /// Encodes the legacy execution form: zero is `[0]`, otherwise minimal big-endian.
    pub fn to_legacy_minimal_bytes(self) -> Vec<u8> {
        let fixed = self.to_fixed_be_bytes();
        let first = fixed.iter().position(|byte| *byte != 0).unwrap_or(31);
        fixed[first..].to_vec()
    }
}
impl From<U256> for FinalChainTransactionValue {
    fn from(value: U256) -> Self {
        Self(value)
    }
}
impl From<FinalChainTransactionValue> for U256 {
    fn from(value: FinalChainTransactionValue) -> Self {
        value.0
    }
}
impl TryFrom<&[u8]> for FinalChainTransactionValue {
    type Error = FinalChainTransactionValueLengthError;
    fn try_from(bytes: &[u8]) -> Result<Self, Self::Error> {
        Self::try_from_be_slice(bytes)
    }
}

/// Zero-based position of a transaction in one finalized FinalChain block.
///
/// The domain is exactly `u32`, matching durable transaction-location and
/// receipt schemas. Construction from wider collection or FFI indices is
/// checked so no position can be silently truncated. The type intentionally
/// exposes no arithmetic or dereference operations; callers must name a
/// checked conversion at boundaries.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct FinalChainTransactionPosition(u32);

impl FinalChainTransactionPosition {
    /// Constructs a position already proven to be in the `u32` domain.
    pub const fn new(position: u32) -> Self {
        Self(position)
    }

    /// Returns the schema-width position for persistence and query carriers.
    pub const fn as_u32(self) -> u32 {
        self.0
    }
}

impl From<u32> for FinalChainTransactionPosition {
    fn from(position: u32) -> Self {
        Self::new(position)
    }
}

impl From<FinalChainTransactionPosition> for u32 {
    fn from(position: FinalChainTransactionPosition) -> Self {
        position.as_u32()
    }
}

impl TryFrom<u64> for FinalChainTransactionPosition {
    type Error = std::num::TryFromIntError;

    fn try_from(position: u64) -> Result<Self, Self::Error> {
        Ok(Self::new(u32::try_from(position)?))
    }
}

impl TryFrom<usize> for FinalChainTransactionPosition {
    type Error = std::num::TryFromIntError;

    fn try_from(position: usize) -> Result<Self, Self::Error> {
        Ok(Self::new(u32::try_from(position)?))
    }
}

/// Transient FinalChain call request routed from C++ into Rust.
///
/// This type intentionally models the execution-facing fields Rust needs for
/// deterministic native/precompile reads and DPoS mutation simulation. Values
/// are kept as big-endian byte strings at the boundary so the bridge does not
/// need to interpret C++ `u256` layouts. Mutation calls execute against cloned
/// requested-block snapshots and never publish their staged state.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FinalChainCallRequest {
    /// Block number used for historical reads.
    pub block_number: FinalChainBlockNumber,
    /// Caller address bytes in canonical Ethereum/Taraxa address order.
    pub sender: [u8; 20],
    /// Optional receiver address. `None` represents contract creation.
    pub receiver: Option<[u8; 20]>,
    /// Transaction value as an unsigned big-endian integer byte string.
    pub value: FinalChainTransactionValue,
    /// Gas price in the EVM `u256` domain.
    pub gas_price: FinalChainGasPrice,
    /// Gas limit supplied by the caller.
    pub gas_limit: FinalChainGas,
    /// Call input data.
    pub input: Vec<u8>,
}

/// Result of a Rust-backed transient FinalChain call.
///
/// EVM-style failures are represented as error strings in the result to match
/// the C++ `state_api::ExecutionResult` contract. Infrastructure failures still
/// use `anyhow::Result` at the API boundary.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FinalChainCallOutcome {
    /// Returned call data bytes.
    pub code_retval: Vec<u8>,
    /// Contract logs produced by the transient call. These are returned to the
    /// caller but are never persisted as finalized receipts.
    pub logs: Vec<FinalChainCallLog>,
    /// Gas used by the transient call.
    pub gas_used: FinalChainGas,
    /// EVM/code-level error text, if any.
    pub code_err: String,
    /// Consensus/account-level error text, if any.
    pub consensus_err: String,
}

/// One EVM-compatible log produced by a transient FinalChain call.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FinalChainCallLog {
    /// Emitting contract address.
    pub address: [u8; 20],
    /// Ordered event signature and indexed argument topics.
    pub topics: Vec<[u8; 32]>,
    /// ABI-encoded non-indexed event data.
    pub data: Vec<u8>,
}

/// Finalized DAG block summary needed by Rust finalization reward accounting.
///
/// The full DAG block remains a C++ type during this slice. Rust only needs the
/// author and ordered transaction hashes to reproduce deterministic fee reward
/// assignment for native transaction finalization.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FinalizationDagBlock {
    /// DAG block author address bytes.
    pub author: [u8; 20],
    /// Legacy VDF difficulty used by Aspen DAG reward counting.
    pub difficulty: u16,
    /// Transaction hashes carried by this DAG block.
    pub transaction_hashes: Vec<[u8; 32]>,
}

/// Transaction data needed by Rust finalization while transaction ownership is
/// still held by the C++ `Transaction` type at the bridge boundary.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FinalizationTransaction {
    /// Canonical transaction hash bytes.
    pub hash: [u8; 32],
    /// Recovered sender address bytes.
    pub sender: [u8; 20],
    /// Receiver address bytes for calls and value transfers.
    pub receiver: Option<[u8; 20]>,
    /// Transaction nonce.
    pub nonce: FinalChainNonce,
    /// Transaction value as unsigned big-endian integer bytes.
    pub value: FinalChainTransactionValue,
    /// Gas price in the EVM `u256` domain.
    pub gas_price: FinalChainGasPrice,
    /// Gas limit supplied by the transaction.
    pub gas_limit: FinalChainGas,
    /// Transaction input data.
    pub data: Vec<u8>,
    /// Canonical transaction RLP.
    pub rlp: Vec<u8>,
}

#[cfg(test)]
mod transaction_position_tests {
    use super::FinalChainTransactionPosition;

    #[test]
    fn position_accepts_exact_u32_domain() {
        let maximum = FinalChainTransactionPosition::try_from(u64::from(u32::MAX)).unwrap();
        assert_eq!(maximum.as_u32(), u32::MAX);
        assert_eq!(u32::from(maximum), u32::MAX);
        assert_eq!(FinalChainTransactionPosition::from(7u32).as_u32(), 7);
    }

    #[test]
    fn position_rejects_wider_values() {
        assert!(FinalChainTransactionPosition::try_from(u64::from(u32::MAX) + 1).is_err());
        if usize::BITS > u32::BITS {
            assert!(FinalChainTransactionPosition::try_from(u32::MAX as usize + 1).is_err());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gas_price_accepts_zero_through_32_bytes_and_preserves_value() {
        for length in [0, 1, 31, 32] {
            let mut bytes = vec![0; length];
            if let Some(last) = bytes.last_mut() {
                *last = 7;
            }
            let price = FinalChainGasPrice::try_from(bytes.as_slice()).unwrap();
            assert_eq!(
                price.as_u256(),
                if length == 0 {
                    U256::zero()
                } else {
                    U256::from(7)
                }
            );
            assert_eq!(price.to_fixed_be_bytes().len(), 32);
        }
        let leading_zero = FinalChainGasPrice::try_from(&[0, 1][..]).unwrap();
        assert_eq!(leading_zero.as_u256(), U256::one());
        let maximum = FinalChainGasPrice::from_u256(U256::MAX);
        assert_eq!(
            FinalChainGasPrice::from_be_bytes(maximum.to_fixed_be_bytes()),
            maximum
        );
    }

    #[test]
    fn gas_price_rejects_33_bytes_with_actual_length() {
        let error = FinalChainGasPrice::try_from(&[0; 33][..]).unwrap_err();
        assert_eq!(error.actual(), 33);
    }

    #[test]
    fn gas_price_checked_fee_handles_zero_success_and_overflow() {
        assert_eq!(
            FinalChainGasPrice::zero().checked_fee(u64::MAX.into()),
            Some(U256::zero())
        );
        assert_eq!(
            FinalChainGasPrice::from(U256::from(3)).checked_fee(7.into()),
            Some(U256::from(21))
        );
        assert_eq!(
            FinalChainGasPrice::from(U256::MAX).checked_fee(2.into()),
            None
        );
    }

    #[test]
    fn final_chain_gas_checked_arithmetic_preserves_boundaries() {
        assert!(FinalChainGas::ZERO.is_zero());
        assert_eq!(FinalChainGas::new(7).as_u64(), 7);
        assert_eq!(FinalChainGas::new(7).checked_add(5.into()), Some(12.into()));
        assert_eq!(FinalChainGas::new(7).checked_sub(5.into()), Some(2.into()));
        assert_eq!(FinalChainGas::new(u64::MAX).checked_add(1.into()), None);
        assert_eq!(FinalChainGas::ZERO.checked_sub(1.into()), None);
    }

    #[test]
    fn transaction_value_accepts_boundary_widths_and_encodes_both_forms() {
        for length in [0, 1, 31, 32] {
            let mut bytes = vec![0; length];
            if let Some(last) = bytes.last_mut() {
                *last = 9;
            }
            let value = FinalChainTransactionValue::try_from(bytes.as_slice()).unwrap();
            assert_eq!(value.to_fixed_be_bytes().len(), 32);
            assert_eq!(value.is_zero(), length == 0);
        }
        assert_eq!(
            FinalChainTransactionValue::zero().to_legacy_minimal_bytes(),
            vec![0]
        );
        assert_eq!(
            FinalChainTransactionValue::try_from(&[0, 1][..])
                .unwrap()
                .to_legacy_minimal_bytes(),
            vec![1]
        );
        let maximum = FinalChainTransactionValue::from_u256(U256::MAX);
        assert_eq!(maximum.to_fixed_be_bytes(), [0xff; 32]);
    }

    #[test]
    fn transaction_value_rejects_33_bytes_with_actual_length() {
        let error = FinalChainTransactionValue::try_from(&[0; 33][..]).unwrap_err();
        assert_eq!(error.actual(), 33);
    }
}
