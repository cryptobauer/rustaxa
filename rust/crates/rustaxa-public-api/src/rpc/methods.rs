//! Public methods backed by the native chain owner or node configuration.

use rustaxa_execution::ProductionQueryClient;
use serde_json::{json, Value};

use super::{Dispatcher, Error, ParameterType};

impl Dispatcher {
    /// Registers the latest finalized block number from the production query owner.
    /// A query failure returns an internal RPC error with the owner message.
    pub fn register_block_number(&mut self, query: ProductionQueryClient) {
        self.register_method("eth_blockNumber", &[], move |_| {
            query
                .final_chain_last_block_number()
                .map(|height| Value::String(quantity(height)))
                .map_err(|error| Error::Internal(error.to_string()))
        });
    }

    /// Registers the static Ethereum configuration methods and uncle queries.
    /// The node has no uncles. These queries still validate the legacy arguments.
    pub fn register_eth_config(&mut self, chain_id: u64, address: [u8; 20]) {
        let address_hex = format!("0x{}", hex::encode(address));
        self.register_constant("eth_protocolVersion", &[], json!(quantity(63)));
        self.register_constant("eth_coinbase", &[], json!(&address_hex));
        self.register_constant("eth_accounts", &[], json!([address_hex]));
        let chain_id = if chain_id == 0 {
            Value::Null
        } else {
            json!(quantity(chain_id))
        };
        self.register_constant("eth_chainId", &[], chain_id);
        for method in [
            "eth_getUncleCountByBlockHash",
            "eth_getUncleCountByBlockNumber",
        ] {
            self.register_constant(method, &[ParameterType::String], json!("0x0"));
        }
        for method in [
            "eth_getUncleByBlockHashAndIndex",
            "eth_getUncleByBlockNumberAndIndex",
        ] {
            self.register_constant(
                method,
                &[ParameterType::String, ParameterType::String],
                Value::Null,
            );
        }
    }

    /// Registers the network version as the decimal chain ID string.
    pub fn register_net_version(&mut self, chain_id: u64) {
        self.register_constant("net_version", &[], json!(chain_id.to_string()));
    }

    /// Registers module discovery with the node's Test and Debug options.
    pub fn register_modules(&mut self, test_rpc: bool, debug_rpc: bool) {
        let mut modules = json!({"eth": "1.0", "net": "1.0", "taraxa": "1.0"});
        if test_rpc {
            modules["test"] = json!("1.0");
        }
        if debug_rpc {
            modules["debug"] = json!("1.0");
        }
        self.register_constant("rpc_modules", &[], modules);
    }

    fn register_constant(
        &mut self,
        name: &'static str,
        parameters: &'static [ParameterType],
        value: Value,
    ) {
        self.register_method(name, parameters, move |_| Ok(value.clone()));
    }
}

fn quantity(value: u64) -> String {
    format!("0x{value:x}")
}
