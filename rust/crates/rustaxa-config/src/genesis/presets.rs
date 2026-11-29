//! Embedded genesis templates shared with the pure-C++ reference.

use anyhow::{Context, Result, bail};
use serde_json::Value;

pub(crate) const MAINNET: u64 = 841;
const TESTNET: u64 = 842;
const DEVNET: u64 = 843;

const MAINNET_GENESIS: &str = include_str!(
    "../../../../../libraries/cli/include/cli/config_jsons/mainnet/mainnet_genesis.json"
);
const TESTNET_GENESIS: &str = include_str!(
    "../../../../../libraries/cli/include/cli/config_jsons/testnet/testnet_genesis.json"
);
const DEVNET_GENESIS: &str = include_str!(
    "../../../../../libraries/cli/include/cli/config_jsons/devnet/devnet_genesis.json"
);
const DEFAULT_GENESIS: &str = include_str!(
    "../../../../../libraries/cli/include/cli/config_jsons/default/default_genesis.json"
);

pub(crate) fn named_chain(name: &str) -> Result<u64> {
    match name.to_ascii_lowercase().as_str() {
        "mainnet" => Ok(MAINNET),
        "testnet" => Ok(TESTNET),
        "devnet" => Ok(DEVNET),
        _ => bail!("--chain requires mainnet, testnet, or devnet"),
    }
}

pub(crate) fn genesis(chain: u64) -> Result<Value> {
    let template = match chain {
        MAINNET => MAINNET_GENESIS,
        TESTNET => TESTNET_GENESIS,
        DEVNET => DEVNET_GENESIS,
        _ => DEFAULT_GENESIS,
    };
    let mut selected: Value = serde_json::from_str(template).context("invalid embedded genesis")?;
    selected["chain_id"] = chain.into();
    Ok(selected)
}
