//! Options for the explicit existing-state daemon invocation.

use crate::genesis::presets;
use crate::logging::LoggingOverrides;
use crate::network::NetworkOverrides;
use crate::services::ServicesArgs;
use crate::wallet::WalletOverrides;
use anyhow::{Context, Result, bail, ensure};
use std::path::PathBuf;

#[derive(Default)]
pub(super) struct StartArgs<'a> {
    pub config_only: bool,
    pub overwrite: bool,
    pub config: Option<PathBuf>,
    pub genesis: Option<PathBuf>,
    pub wallets: Vec<PathBuf>,
    pub data: Option<PathBuf>,
    pub chain: Option<u64>,
    pub network: NetworkOverrides,
    pub services: ServicesArgs,
    pub logging: LoggingOverrides,
    pub keys: WalletOverrides<'a>,
}

impl<'a> StartArgs<'a> {
    pub(super) fn parse(args: &'a [String]) -> Result<Self> {
        let mut result = Self::default();
        let mut command = None;
        let mut args = args.iter().map(String::as_str).peekable();
        while let Some(argument) = args.next() {
            let (flag, attached) = argument
                .split_once('=')
                .map_or((argument, None), |(flag, value)| (flag, Some(value)));
            let values: Vec<_> = attached
                .into_iter()
                .chain(std::iter::from_fn(|| {
                    args.next_if(|value| !value.starts_with("--"))
                }))
                .collect();
            if result.network.parse_option(flag, &values)?
                || result.services.parse_option(flag, &values)?
                || result.logging.parse_option(flag, &values)?
            {
                continue;
            }
            if flag == "--command" {
                let value = single_value(flag, &values)?;
                ensure!(matches!(value, "config" | "node"), "unknown node command");
                assign(&mut command, value, flag)?;
                result.config_only = value == "config";
                continue;
            }
            if flag == "--overwrite-config" {
                ensure!(
                    values.is_empty() && !result.overwrite,
                    "invalid --overwrite-config"
                );
                result.overwrite = true;
                continue;
            }
            if flag == "--wallet" {
                ensure!(result.wallets.is_empty(), "duplicate --wallet");
                ensure!(!values.is_empty(), "--wallet requires a path");
                for path in values {
                    ensure!(!path.is_empty(), "--wallet requires a path");
                    result.wallets.push(path.into());
                }
                continue;
            }
            match flag {
                "--config" | "--genesis" | "--data-dir" | "--chain" | "--chain-id"
                | "--node-secret" | "--vrf-secret" => {}
                _ => bail!("unsupported option for the qualified TOML node start"),
            }
            let value = single_value(flag, &values)?;
            match flag {
                "--chain" | "--chain-id" => {
                    ensure!(result.chain.is_none(), "select only one chain");
                    result.chain = Some(if flag == "--chain" {
                        presets::named_chain(value)?
                    } else {
                        value
                            .parse::<u32>()
                            .context("--chain-id requires an unsigned 32-bit integer")?
                            .into()
                    });
                }
                "--node-secret" => assign(&mut result.keys.node, value, flag)?,
                "--vrf-secret" => assign(&mut result.keys.vrf, value, flag)?,
                "--config" => assign(&mut result.config, value.into(), flag)?,
                "--genesis" => assign(&mut result.genesis, value.into(), flag)?,
                "--data-dir" => assign(&mut result.data, value.into(), flag)?,
                _ => unreachable!("checked option"),
            }
        }
        Ok(result)
    }
}

pub(super) fn assign<T>(target: &mut Option<T>, value: T, flag: &str) -> Result<()> {
    ensure!(target.is_none(), "duplicate {flag}");
    *target = Some(value);
    Ok(())
}

pub(super) fn single_value<'a>(flag: &str, values: &[&'a str]) -> Result<&'a str> {
    ensure!(values.len() == 1, "{flag} requires one value");
    Ok(values[0])
}
