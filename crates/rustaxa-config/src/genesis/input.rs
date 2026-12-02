//! Decode numeric and byte fields from the existing genesis JSON document.

use anyhow::{Context, Result, anyhow, bail};
use ethereum_types::U256;
use serde_json::Value;

pub(super) fn integer<T: TryFrom<u64>>(value: &Value, name: &str) -> Result<T> {
    let number = if let Some(number) = value.as_u64() {
        number
    } else if let Some(word) = value.as_str() {
        if let Some(digits) = word.strip_prefix("0x") {
            u64::from_str_radix(digits, 16)
        } else {
            word.parse()
        }
        .with_context(|| format!("invalid genesis integer in {name}"))?
    } else {
        bail!("missing or invalid genesis integer in {name}");
    };
    T::try_from(number).map_err(|_| anyhow!("out-of-range genesis integer in {name}"))
}

pub(super) fn amount(value: &Value, name: &str) -> Result<U256> {
    if let Some(number) = value.as_u64() {
        return Ok(U256::from(number));
    }
    let word = value
        .as_str()
        .with_context(|| format!("missing or invalid genesis amount in {name}"))?;
    let parsed = if let Some(digits) = word.strip_prefix("0x") {
        U256::from_str_radix(digits, 16).ok()
    } else {
        U256::from_dec_str(word).ok()
    };
    parsed.with_context(|| format!("out-of-range genesis amount in {name}"))
}

pub(super) fn bytes<const N: usize>(word: &str, name: &str) -> Result<[u8; N]> {
    let mut value = [0; N];
    hex::decode_to_slice(word.strip_prefix("0x").unwrap_or(word), &mut value)
        .map_err(|_| anyhow!("invalid {name}, expected {N} bytes"))?;
    Ok(value)
}

pub(super) fn field_bytes<const N: usize>(value: &Value, name: &str) -> Result<[u8; N]> {
    let word = value
        .as_str()
        .ok_or_else(|| anyhow!("missing or invalid {name}"))?;
    bytes(word, name)
}

/// Read the legacy JSON unsigned gas estimate. A missing or null field means zero.
/// Booleans map to zero or one. Nonnegative real numbers truncate toward zero.
pub(super) fn dag_gas_estimation(value: &Value) -> Result<u64> {
    let estimate = match value {
        Value::Null => Some(0),
        Value::Bool(flag) => Some(u64::from(*flag)),
        Value::Number(number) if number.is_f64() => number
            .as_f64()
            .filter(|value| (0.0..(u64::MAX as f64)).contains(value))
            .map(|value| value as u64),
        _ => value.as_u64(),
    };
    estimate.context("invalid dag_genesis_block.gas_estimation")
}
