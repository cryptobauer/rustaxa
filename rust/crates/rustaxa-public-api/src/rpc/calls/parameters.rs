//! Convert Ethereum call arguments to the native FinalChain call request.

use ethereum_types::U256;
use rustaxa_types::FinalChainCallRequest;
use serde_json::Value;

use crate::rpc::account::parameters::{address, json_string, number, object_field, slot};
use crate::rpc::Error;

pub(super) fn transaction_request(
    transaction: &Value,
    default_gas_limit: u64,
) -> Result<FinalChainCallRequest, Error> {
    let sender = field(transaction, "from", address)?.unwrap_or_default();
    let receiver = field(transaction, "to", |text| match text {
        "" | "0x" => Ok(None),
        _ => address(text).map(Some),
    })?
    .flatten();
    let value = field(transaction, "value", word)?.unwrap_or_default();
    let gas = field(transaction, "gas", number)?.unwrap_or(default_gas_limit);
    let gas_price = field(transaction, "gasPrice", word)?.unwrap_or_default();
    let mut input = object_field(transaction, "data")
        .or_else(|| object_field(transaction, "input"))
        .map(|value| bytes(&json_string(value)?))
        .transpose()?
        .unwrap_or_default();
    if let Some(code) = field(transaction, "code", bytes)? {
        input = code;
    }
    // The legacy endpoint validates nonce syntax. The native simulation does not take a nonce.
    field(transaction, "nonce", word)?;

    Ok(FinalChainCallRequest {
        block_number: 0.into(),
        sender,
        receiver,
        value: value.into(),
        gas_price: gas_price.into(),
        gas_limit: gas.into(),
        input,
    })
}

fn field<T>(
    transaction: &Value,
    name: &str,
    parse: impl FnOnce(&str) -> Result<T, Error>,
) -> Result<Option<T>, Error> {
    object_field(transaction, name)
        .map(|value| parse(&json_string(value)?))
        .transpose()
}

fn word(text: &str) -> Result<U256, Error> {
    slot(text).map(|bytes| U256::from_big_endian(&bytes))
}

/// Reads a hex byte string. An odd leading digit supplies the low half of the first byte.
pub(in crate::rpc) fn bytes(text: &str) -> Result<Vec<u8>, Error> {
    let invalid = || {
        Error::Internal(format!(
            "Cannot intepret '{text}' as bytes; must be 0x-prefixed hex or decimal."
        ))
    };
    let mut digits = text.strip_prefix("0x").unwrap_or(text).as_bytes();
    let mut result = vec![0; digits.len().div_ceil(2)];
    let mut output = result.as_mut_slice();
    if digits.len() % 2 != 0 {
        output[0] = char::from(digits[0]).to_digit(16).ok_or_else(invalid)? as u8;
        output = &mut output[1..];
        digits = &digits[1..];
    }
    hex::decode_to_slice(digits, output).map_err(|_| invalid())?;
    Ok(result)
}
