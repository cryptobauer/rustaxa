//! Execute commands that return before opening operator files or starting App.

use crate::arguments::StartArgs;
use crate::ffi::ProcessArgument;
use crate::wallet::{NodeKey, VrfKey};
use anyhow::{Context, Result};
use std::fs::File;
use std::io::{self, Write};
use std::os::fd::AsFd;
use zeroize::{Zeroize, Zeroizing};

pub(super) enum Utility<'a> {
    Help,
    Version,
    Account(Option<&'a str>),
    Vrf(Option<&'a str>),
}

/// Return false for node and config commands, leaving argv for their resolver.
/// For a utility or a rejected invocation, clear its writable argument bytes.
pub(crate) fn execute_utility(
    args: &mut [ProcessArgument<'_>],
    version_json: &str,
) -> Result<bool> {
    if !args.iter().any(|arg| {
        let flag = arg
            .bytes
            .split(|byte| *byte == b'=')
            .next()
            .unwrap_or_default();
        matches!(flag, b"--help" | b"--version" | b"--command")
    }) {
        return Ok(false);
    }
    let result = run(args, version_json);
    if !matches!(result, Ok(false)) {
        for argument in args {
            argument.bytes.zeroize();
        }
    }
    result
}

fn run(args: &[ProcessArgument<'_>], version_json: &str) -> Result<bool> {
    let words = args
        .iter()
        .map(|arg| std::str::from_utf8(arg.bytes).context("daemon arguments must be UTF-8"))
        .collect::<Result<Vec<_>>>()?;
    let flags = StartArgs::parse_words(words.into_iter())?;
    let Some(command) = flags.utility else {
        return Ok(false);
    };
    // Write key material directly to the output descriptor. A process-wide
    // buffered writer can retain a copy after a utility returns.
    let mut output = File::from(io::stdout().as_fd().try_clone_to_owned()?);
    match command {
        Utility::Help => {
            let metadata: serde_json::Value = serde_json::from_str(version_json)?;
            let version = metadata["version"]
                .as_str()
                .context("missing build version")?;
            writeln!(
                output,
                "NAME:\n  taraxad - Taraxa blockchain full node implementation\nVERSION:\n  {version}\nUSAGE:\n  taraxad [options]\n\n{HELP}"
            )?;
        }
        Utility::Version => writeln!(output, "{version_json}")?,
        Utility::Account(key) => {
            let key = NodeKey::select(key)?;
            write_secret(&mut output, "node_secret", key.secret.as_slice())?;
            writeln!(output, "\"node_public\" : \"{}\"", hex::encode(key.public))?;
            writeln!(
                output,
                "\"node_address\" : \"{}\"",
                hex::encode(key.address)
            )?;
        }
        Utility::Vrf(key) => {
            let key = VrfKey::select(key)?;
            write_secret(&mut output, "vrf_secret", key.secret.as_slice())?;
            writeln!(output, "\"vrf_public\" : \"{}\"", hex::encode(key.public))?;
        }
    }
    output.flush()?;
    Ok(true)
}

fn write_secret(output: &mut impl Write, name: &str, secret: &[u8]) -> Result<()> {
    let hex = Zeroizing::new(hex::encode(secret));
    writeln!(output, "\"{name}\" : \"{}\"", hex.as_str())?;
    Ok(())
}

const HELP: &str = "\
  --help                              Print command help
  --version                           Print build metadata as JSON
  --command node                      Start from existing chain stores (default)
  --command config                    Generate or update validated operator files
  --command account [KEY]             Generate or derive an account key and address
  --command vrf [KEY]                 Generate or derive a VRF key pair

Operator files and paths
  --config PATH                       Node TOML (default ~/.taraxa/config.toml)
  --genesis PATH                      Genesis JSON (default ~/.taraxa/genesis.json)
  --wallet PATH...                    Ordered JSON wallets (default ~/.taraxa/wallet.json)
  --data-dir PATH                     Override the TOML data path (default ~/.taraxa/data)
  --chain NAME                        Select mainnet (default), testnet, or devnet for generation
  --chain-id ID                       Select a numeric chain for generation
  --node-secret HEX                   Override wallet zero's 32-byte node secret
  --vrf-secret HEX                    Override wallet zero's 64-byte VRF secret
  --overwrite-config                  Persist file overrides, including supplied wallet keys

Network and logging
  --boot-nodes HOST:PORT/ID...        Replace boot peers
  --boot-nodes-append HOST:PORT/ID... Add or update boot peers by ID
  --public-ip IP                      Override the advertised IP for this run
  --port PORT                         Override the P2P port for this run (0 uses TOML)
  --log-configurations NAME...        Enable the named logging profiles
  --log-channels NAME:LEVEL...        Replace channels in the first logging profile
  --log-channels-append NAME:LEVEL... Add or update channels in the first logging profile

Services
  --plugins NAME...                   Activate RPC or light (default RPC)
  --light                             Add the light plugin
  --rpc.threads N                     Set RPC threads (1 to 20, 0 uses TOML)
  --rpc.debug                         Enable Debug RPC
  --rpc.enable-test-rpc               Enable Test RPC
  --light.history N                   Set retained blocks (minimum one day at Cacti timing)
  --light.no_state_db_pruning         Disable state database pruning
  --light.no_live_cleanup             Disable cleanup on finalized blocks

Maintenance
  --destroy-db                        Remove the selected data directory's db entry
  --rebuild-network                   Remove the selected data directory's net entry
  --rebuild-db                        Request database rebuild
  --rebuild-db-period PERIOD          Request database rebuild up to PERIOD
  --revert-to-period PERIOD           Request database revert to PERIOD
  --migrate-only                      Request database migration
  --migrate-receipts-by-period        Request receipt migration

Existing-store startup rejects rebuild, migration, and nonzero rebuild or revert periods.";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_clears_utility_keys_and_node_dispatch_retains_its_argv() {
        let original = [
            b"--command=account".to_vec(),
            b"malformed-private-input".to_vec(),
        ];
        let mut invalid = original.clone();
        let mut args: Vec<_> = invalid
            .iter_mut()
            .map(|bytes| ProcessArgument { bytes })
            .collect();
        let error = execute_utility(&mut args, "{}").unwrap_err();
        assert!(!error.to_string().contains("private"));
        assert!(invalid.iter().flatten().all(|byte| *byte == 0));

        let original = [
            b"--command".to_vec(),
            b"config".to_vec(),
            b"--vrf-secret=preserved-until-resolve".to_vec(),
        ];
        let mut valid = original.clone();
        let mut args: Vec<_> = valid
            .iter_mut()
            .map(|bytes| ProcessArgument { bytes })
            .collect();
        assert!(!execute_utility(&mut args, "{}").unwrap());
        assert_eq!(valid, original);
    }
}
