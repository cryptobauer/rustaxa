//! Read or generate operator documents and validate their effective inputs in memory.
//! The caller commits pending file changes only after validating the full host startup.

mod writes;

use crate::arguments::StartArgs;
use crate::genesis::{Genesis, presets};
use crate::node_settings::{NodePaths, NodeSettings};
use crate::wallet::{Wallet, WalletOverrides};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::path::Path;
use writes::InputFile;
pub(super) use writes::PendingWrites;
use zeroize::Zeroizing;

/// Effective inputs and selected file updates. Preparation never opens the databases.
pub(super) struct PreparedFiles {
    pub settings: NodeSettings,
    pub paths: NodePaths,
    pub genesis: Genesis,
    pub wallets: Vec<Wallet>,
    pub writes: PendingWrites,
}

/// Read existing files or generate absent inputs from the selected profile.
/// A missing node TOML requires an explicit config command. Node startup keeps
/// overrides in memory unless the operator requested replacement.
pub(super) fn prepare(
    flags: &StartArgs<'_>,
    default_data_dir: &Path,
    hardware_threads: u32,
) -> Result<PreparedFiles> {
    let mut paths = NodePaths::select(flags, default_data_dir)?;
    let mut writes = PendingWrites::default();
    let chain = flags.chain.unwrap_or(presets::MAINNET);
    let explicit = flags.config_only || flags.overwrite;
    let config = InputFile::read(&paths.config)?;
    ensure!(
        config.bytes.is_some() || flags.config_only,
        "missing node settings at {}. Use --command config to generate this file",
        paths.config.display()
    );
    paths.config_modified = config.modified();
    let text = match &config.bytes {
        Some(bytes) => std::str::from_utf8(bytes).context("node TOML requires UTF-8")?,
        None => crate::node_profiles::template(chain),
    };
    let settings = NodeSettings::from_document(text, flags, &mut paths, hardware_threads)?;
    let config_update = if explicit {
        let mut document = text
            .parse::<toml_edit::DocumentMut>()
            .context("invalid node TOML")?;
        if let Some(data) = flags
            .data
            .as_ref()
            .filter(|path| !path.as_os_str().is_empty())
        {
            crate::toml_rows::set_scalar(
                &mut document["data_path"],
                data.to_str().context("data path requires UTF-8")?,
            );
        }
        flags.network.persist(&mut document, &settings.network)?;
        flags.logging.persist(&mut document, &settings.logging)?;
        let output = document.to_string();
        (config.bytes.is_none() || output != text).then(|| Zeroizing::new(output.into_bytes()))
    } else {
        None
    };
    writes.add(config, config_update)?;

    let input = InputFile::read(&paths.genesis)?;
    let mut document: Value = match &input.bytes {
        Some(bytes) => serde_json::from_slice(bytes)
            .with_context(|| format!("cannot decode genesis at {}", paths.genesis.display()))?,
        None => presets::genesis(chain)?,
    };
    let genesis = Genesis::from_document(&document)?;
    let mut changed = input.bytes.is_none();
    if explicit {
        let mut preset = presets::genesis(genesis.chain_id)?;
        if document["hardforks"] != preset["hardforks"] {
            document["hardforks"] = preset["hardforks"].take();
            changed = true;
        }
    }
    let update = if changed {
        let mut bytes = serde_json::to_vec_pretty(&document)?;
        bytes.push(b'\n');
        Some(Zeroizing::new(bytes))
    } else {
        None
    };
    writes.add(input, update)?;

    let mut wallets = Vec::with_capacity(paths.wallets.len());
    for (index, path) in paths.wallets.iter().enumerate() {
        let input = InputFile::read(path)?;
        let keys = if index == 0 {
            flags.keys
        } else {
            WalletOverrides::default()
        };
        let index = index as u64;
        let (wallet, update) = match &input.bytes {
            Some(bytes) => {
                let wallet = Wallet::parse(bytes, index, keys)
                    .with_context(|| format!("invalid wallet {index} at {}", path.display()))?;
                let update = if explicit && (keys.node.is_some() || keys.vrf.is_some()) {
                    Some(wallet.updated_json(bytes)?)
                } else {
                    None
                };
                (wallet, update)
            }
            None => {
                let base = Wallet::generate(
                    index,
                    if explicit {
                        keys
                    } else {
                        WalletOverrides::default()
                    },
                )?;
                let bytes = base.to_json()?;
                let wallet = if !explicit && (keys.node.is_some() || keys.vrf.is_some()) {
                    Wallet::parse(&bytes, index, keys)?
                } else {
                    base
                };
                (wallet, Some(bytes))
            }
        };
        writes.add(input, update)?;
        wallets.push(wallet);
    }
    Wallet::validate_ordered(&wallets)?;
    Ok(PreparedFiles {
        settings,
        paths,
        genesis,
        wallets,
        writes,
    })
}
