//! Convert Ethereum call arguments to the native FinalChain call request.

use rustaxa_types::FinalChainCallRequest;
use serde_json::Value;

use crate::rpc::Error;
use crate::rpc::account::parameters::{address, field, json_string, number, object_field, word};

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
    if !digits.len().is_multiple_of(2) {
        hex::decode_to_slice([b'0', digits[0]], &mut output[..1]).map_err(|_| invalid())?;
        output = &mut output[1..];
        digits = &digits[1..];
    }
    hex::decode_to_slice(digits, output).map_err(|_| invalid())?;
    Ok(result)
}
