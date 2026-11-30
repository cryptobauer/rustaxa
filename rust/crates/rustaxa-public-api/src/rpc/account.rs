//! Ethereum account reads from the production FinalChain query client.

pub(super) mod parameters;

use std::sync::Arc;

use ethereum_types::U256;
use rustaxa_execution::ProductionQueryClient;
use serde_json::Value;

use super::{Dispatcher, Error, ParameterType};
use parameters::{address, block_number, json_string, slot};

const EMPTY_STORAGE_ROOT: &str =
    "0x1dcc4de8dec75d7aab85b567b6ccd41ad312451b948a7413f0a142fd40d49347";

enum AccountField {
    Balance,
    Nonce,
    StorageRoot,
}

impl Dispatcher {
    /// Registers balance, nonce, storage root, storage word, and code reads.
    /// They use finalized state and return the legacy zero or empty values for
    /// missing state. Invalid arguments and query failures return RPC errors.
    pub fn register_eth_account_reads(&mut self, query: ProductionQueryClient) {
        let query = Arc::new(query);
        let address_and_block = &[ParameterType::String, ParameterType::Any];
        for (method, field) in [
            ("eth_getBalance", AccountField::Balance),
            ("eth_getTransactionCount", AccountField::Nonce),
            ("eth_getStorageRoot", AccountField::StorageRoot),
        ] {
            let query = Arc::clone(&query);
            self.register_method(method, address_and_block, move |args| {
                account_field(&query, &field, args).map(Value::String)
            });
        }

        let storage_query = Arc::clone(&query);
        self.register_method(
            "eth_getStorageAt",
            &[
                ParameterType::String,
                ParameterType::Any,
                ParameterType::Any,
            ],
            move |args| {
                let position = json_string(&args[1])?;
                let block = resolve_block(&storage_query, &args[2])?;
                let address = address(args[0].as_str().unwrap())?;
                let slot = slot(&position)?;
                let word = storage_query
                    .finalized_storage(block, address, slot)
                    .map_err(owner_error)?;
                Ok(Value::String(hex_data(&word)))
            },
        );

        self.register_method("eth_getCode", address_and_block, move |args| {
            let block = resolve_block(&query, &args[1])?;
            let address = address(args[0].as_str().unwrap())?;
            let code = query.finalized_code(block, address).map_err(owner_error)?;
            Ok(Value::String(hex_data(&code)))
        });
    }
}

fn account_field(
    query: &ProductionQueryClient,
    field: &AccountField,
    args: &[Value],
) -> Result<String, Error> {
    let address_text = args[0].as_str().unwrap();
    let (address, block) = match field {
        AccountField::StorageRoot => {
            let tag = json_string(&args[1])?;
            (address(address_text)?, block_number(&tag)?)
        }
        AccountField::Balance | AccountField::Nonce => {
            let block = resolve_block(query, &args[1])?;
            (address(address_text)?, block)
        }
    };
    let account = query
        .finalized_account(block, address)
        .map_err(owner_error)?;
    let Some(account) = account else {
        return Ok(match field {
            AccountField::StorageRoot => EMPTY_STORAGE_ROOT.into(),
            AccountField::Balance | AccountField::Nonce => "0x0".into(),
        });
    };

    let nonce = account.nonce.to_bytes();
    let balance = account.balance.value();
    if nonce.len() > 32 || balance.bits() > 256 {
        return Err(Error::Internal(
            "PRODUCTION_QUERY_ACCOUNT_EXCEEDS_U256".into(),
        ));
    }

    Ok(match field {
        AccountField::Balance => format!("0x{balance:x}"),
        AccountField::Nonce => format!("0x{:x}", U256::from_big_endian(&nonce)),
        AccountField::StorageRoot => match account.storage_root {
            Some(root) if root != [0; 32] => hex_data(&root),
            _ => EMPTY_STORAGE_ROOT.into(),
        },
    })
}

fn resolve_block(query: &ProductionQueryClient, arg: &Value) -> Result<Option<u64>, Error> {
    parameters::block_argument(arg, |hash| {
        let lookup = query
            .final_chain_block_number_by_hash(hash)
            .map_err(owner_error)?;
        Ok(lookup.found.then_some(lookup.value))
    })
}

fn owner_error(error: anyhow::Error) -> Error {
    Error::Internal(error.to_string())
}

fn hex_data(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";

    let mut output = String::with_capacity(2 + bytes.len() * 2);
    output.push_str("0x");
    for &byte in bytes {
        output.push(char::from(HEX[usize::from(byte >> 4)]));
        output.push(char::from(HEX[usize::from(byte & 0xf)]));
    }
    output
}

#[cfg(test)]
mod tests;
