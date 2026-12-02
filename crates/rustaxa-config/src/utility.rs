//! Execute commands that return before opening operator files or starting App.

use crate::services::LocalLight;
use crate::wallet::{NodeKey, VrfKey};
use anyhow::{Context, Result};
use std::fs::File;
use std::io::{self, Write};
use std::os::fd::AsFd;
use zeroize::Zeroizing;

pub(super) enum Utility<'a> {
    Help,
    Version,
    Account(Option<&'a str>),
    Vrf(Option<&'a str>),
}

/// Writes the selected utility result without opening any node files.
pub(super) fn execute(
    command: Utility<'_>,
    version_json: &str,
    local_light: LocalLight,
) -> Result<()> {
    // Write key material directly to the output descriptor. A process-wide
    // buffered writer can retain a copy after a utility returns.
    let mut output = File::from(io::stdout().as_fd().try_clone_to_owned()?);
    match command {
        Utility::Help => {
            let metadata: serde_json::Value = serde_json::from_str(version_json)?;
            let version = metadata["version"]
                .as_str()
                .context("missing build version")?;
            let (daemon, services) = match local_light {
                LocalLight::LegacyPlugin => ("taraxad", LEGACY_SERVICES_HELP),
                LocalLight::Unsupported => ("rustaxad", CARGO_SERVICES_HELP),
            };
            writeln!(
                output,
                "NAME:\n  {daemon} - Taraxa blockchain full node implementation\nVERSION:\n  {version}\nUSAGE:\n  {daemon} [options]\n\n{HELP}{services}{MAINTENANCE_HELP}"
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
    Ok(())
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
  --log-channels TARGET:LEVEL...      Replace target filters in the first logging profile
  --log-channels-append TARGET:LEVEL... Add or update target filters in the first logging profile

";

const LEGACY_SERVICES_HELP: &str = "\
Services
  --plugins NAME...                   Activate RPC or light (default RPC)
  --light                             Add the light plugin
  --rpc.threads N                     Set RPC threads (1 to 20, 0 uses TOML)
  --rpc.debug                         Enable Debug RPC
  --rpc.enable-test-rpc               Enable Test RPC
  --light.history N                   Set retained blocks (minimum one day at Cacti timing)
  --light.no_state_db_pruning         Disable state database pruning
  --light.no_live_cleanup             Disable cleanup on finalized blocks

";

const CARGO_SERVICES_HELP: &str = "\
Services
  --plugins NAME...                   Activate RPC (default RPC)
  --rpc.threads N                     Set RPC threads (1 to 20, 0 uses TOML)
  --rpc.debug                         Enable Debug RPC
  --rpc.enable-test-rpc               Enable Test RPC

Local Light is unsupported. The daemon rejects --light, --plugins light,
and is_light_node = true in the node settings.

";

const MAINTENANCE_HELP: &str = "\
Maintenance
  --destroy-db                        Remove the selected data directory's db entry
  --rebuild-network                   Remove the selected data directory's net entry
  --rebuild-db                        Request database rebuild
  --rebuild-db-period PERIOD          Request database rebuild up to PERIOD
  --revert-to-period PERIOD           Request database revert to PERIOD
  --migrate-only                      Request database migration
  --migrate-receipts-by-period        Request receipt migration

Existing-store startup rejects rebuild, migration, and nonzero rebuild or revert periods.";
