//! Debug and Test RPC methods. The node registers each namespace with its own switch.

mod debug;
mod test;
mod trace;

pub use debug::previous_cert_votes_json;

use serde_json::Value;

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

#[cfg(test)]
mod tests;
