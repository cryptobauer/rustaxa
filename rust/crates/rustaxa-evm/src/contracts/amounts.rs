//! Full-width execution amounts and their checked persistence or EVM projections.

use num_bigint::{BigInt, BigUint, Sign};
use rustaxa_types::concrete_state::ConcreteAccountBalance;

/// Arbitrary-width non-negative gas price used by transaction-envelope math.
///
/// Up-front fees and refunds use the full value. The EVM `GASPRICE` opcode uses
/// [`ExecutionGasPrice::low_word`], matching the reference's ignored-overflow
/// conversion to a 256-bit stack item.
#[repr(transparent)]
#[derive(Clone, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ExecutionGasPrice(BigUint);

impl ExecutionGasPrice {
    /// Wraps an unsigned gas price without imposing an EVM-word width.
    pub fn new(value: BigUint) -> Self {
        Self(value)
    }

    /// Borrows the value used by full-width envelope arithmetic.
    pub fn value(&self) -> &BigUint {
        &self.0
    }

    /// Returns the low 256 bits used by the EVM `GASPRICE` opcode.
    pub fn low_word(&self) -> [u8; 32] {
        low_u256_word(&self.0)
    }
}

/// Arbitrary-width non-negative value carried by a transaction or call frame.
///
/// Balance admission and transfer use the full value. `CALLVALUE` exposes only
/// the low 256 bits because the pinned Go interpreter ignores conversion
/// overflow at the operand-stack boundary.
#[repr(transparent)]
#[derive(Clone, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ExecutionValue(BigUint);

impl ExecutionValue {
    /// Wraps an unsigned execution value without imposing an EVM-word width.
    pub fn new(value: BigUint) -> Self {
        Self(value)
    }

    /// Borrows the value used by full-width balance arithmetic.
    pub fn value(&self) -> &BigUint {
        &self.0
    }

    /// Returns the low 256 bits used by the EVM `CALLVALUE` opcode.
    pub fn low_word(&self) -> [u8; 32] {
        low_u256_word(&self.0)
    }
}

/// Signed arbitrary-width account balance used inside an execution journal.
///
/// Persisted balances are unsigned, but the reference's zero/system sender
/// bypasses affordability checks and can have a negative intermediate balance.
/// Callers must use [`ExecutionBalance::try_to_persisted`] at a persistence
/// boundary instead of casting or taking an absolute value.
#[repr(transparent)]
#[derive(Clone, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
pub struct ExecutionBalance(BigInt);

impl ExecutionBalance {
    /// Wraps a signed journal balance without narrowing it.
    pub fn new(value: BigInt) -> Self {
        Self(value)
    }

    /// Converts an unsigned committed balance into the signed journal domain.
    pub fn from_persisted(value: &ConcreteAccountBalance) -> Self {
        Self(BigInt::from(value.value().clone()))
    }

    /// Borrows the value used by envelope and frame balance arithmetic.
    pub fn value(&self) -> &BigInt {
        &self.0
    }

    /// Returns the balance modulo 2^256 for EVM balance opcodes.
    ///
    /// The pinned Go `uint256.Int::SetFromBig` loads the low magnitude limbs
    /// and applies two's-complement negation when the source is negative.
    pub fn low_word(&self) -> [u8; 32] {
        let (sign, bytes) = self.0.to_bytes_be();
        let mut word = low_u256_word(&BigUint::from_bytes_be(&bytes));
        if sign == Sign::Minus {
            twos_complement_negate(&mut word);
        }
        word
    }

    /// Converts a settled non-negative journal balance to the shared persisted domain.
    pub fn try_to_persisted(&self) -> Result<ConcreteAccountBalance, BalanceConversionError> {
        match self.0.to_bytes_be() {
            (Sign::Minus, _) => Err(BalanceConversionError::Negative),
            (_, bytes) => Ok(ConcreteAccountBalance::new(BigUint::from_bytes_be(&bytes))),
        }
    }
}

/// Failure to project a signed journal balance into an unsigned boundary.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BalanceConversionError {
    /// The reference-compatible journal value is currently below zero.
    Negative,
}

impl std::fmt::Display for BalanceConversionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Negative => formatter.write_str("execution balance is negative"),
        }
    }
}

impl std::error::Error for BalanceConversionError {}

fn low_u256_word(value: &BigUint) -> [u8; 32] {
    let bytes = value.to_bytes_be();
    let low = &bytes[bytes.len().saturating_sub(32)..];
    let mut word = [0_u8; 32];
    word[32 - low.len()..].copy_from_slice(low);
    word
}

fn twos_complement_negate(word: &mut [u8; 32]) {
    for byte in word.iter_mut() {
        *byte = !*byte;
    }
    for byte in word.iter_mut().rev() {
        let (next, overflow) = byte.overflowing_add(1);
        *byte = next;
        if !overflow {
            break;
        }
    }
}
