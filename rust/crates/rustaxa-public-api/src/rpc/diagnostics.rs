//! Debug and Test RPC methods. The node registers each namespace with its own switch.

mod debug;
mod test;
mod trace;

pub use debug::previous_cert_votes_json;

use ethereum_types::U256;
use serde_json::Value;

use super::account::parameters::{json_string, object_field, slot};
use super::Error;

fn invalid_params() -> Error {
    Error::Procedure {
        code: -32602,
        message: "INVALID_PARAMS: Invalid method parameters (invalid name and/or type) recognised"
            .into(),
        data: Value::Null,
    }
}

fn internal(error: impl std::fmt::Display) -> Error {
    Error::Internal(error.to_string())
}

fn field<T>(
    object: &Value,
    name: &str,
    parse: impl FnOnce(&str) -> Result<T, Error>,
) -> Result<Option<T>, Error> {
    object_field(object, name)
        .map(|value| parse(&json_string(value)?))
        .transpose()
}

fn word(text: &str) -> Result<U256, Error> {
    slot(text).map(|bytes| U256::from_big_endian(&bytes))
}

#[cfg(test)]
mod tests;
