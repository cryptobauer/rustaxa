//! Parse daemon options and select help, version, a utility, config, or node startup.

use crate::logging::LoggingOverrides;
use crate::maintenance::Maintenance;
use crate::network::NetworkOverrides;
use crate::presets;
use crate::services::{LocalLight, ServicesArgs};
use crate::utility::Utility;
use crate::wallet::WalletOverrides;
use anyhow::{Context, Result, bail, ensure};
use std::path::PathBuf;

#[derive(Default)]
pub(super) struct StartArgs<'a> {
    pub config_only: bool,
    pub utility: Option<Utility<'a>>,
    pub maintenance: Maintenance,
    pub overwrite: bool,
    pub config: Option<PathBuf>,
    pub genesis: Option<PathBuf>,
    pub wallets: Vec<PathBuf>,
    pub data: Option<PathBuf>,
    pub chain: Option<u64>,
    pub network: NetworkOverrides,
    pub services: ServicesArgs,
    pub local_light: LocalLight,
    pub logging: LoggingOverrides,
    pub keys: WalletOverrides<'a>,
}

impl<'a> StartArgs<'a> {
    pub(super) fn parse(args: &'a [String]) -> Result<Self> {
        Self::parse_words(args.iter().map(String::as_str))
    }

    pub(super) fn parse_words(args: impl Iterator<Item = &'a str>) -> Result<Self> {
        let mut result = Self::default();
        let mut help = false;
        let mut version = false;
        let mut command = None;
        let mut args = args.peekable();
        let mut values = Vec::new();
        while let Some(argument) = args.next() {
            let (flag, attached) = argument
                .split_once('=')
                .map_or((argument, None), |(flag, value)| (flag, Some(value)));
            values.clear();
            values.extend(attached);
            values.extend(std::iter::from_fn(|| {
                args.next_if(|value| !value.starts_with("--"))
            }));
            if result.maintenance.parse_option(flag, &values)?
                || result.network.parse_option(flag, &values)?
                || result.services.parse_option(flag, &values)?
                || result.logging.parse_option(flag, &values)?
            {
                continue;
            }
            if flag == "--command" {
                ensure!(!values.is_empty(), "--command requires a command name");
                assign(&mut command, std::mem::take(&mut values), flag)?;
                continue;
            }
            if matches!(flag, "--help" | "--version") {
                let switch = if flag == "--help" {
                    &mut help
                } else {
                    &mut version
                };
                ensure!(values.is_empty() && !*switch, "invalid {flag}");
                *switch = true;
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
                for &path in &values {
                    ensure!(!path.is_empty(), "--wallet requires a path");
                    result.wallets.push(path.into());
                }
                continue;
            }
            let value = || single_value(flag, &values);
            match flag {
                "--chain" | "--chain-id" => {
                    let value = value()?;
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
                "--node-secret" => assign(&mut result.keys.node, value()?, flag)?,
                "--vrf-secret" => assign(&mut result.keys.vrf, value()?, flag)?,
                "--config" => assign(&mut result.config, value()?.into(), flag)?,
                "--genesis" => assign(&mut result.genesis, value()?.into(), flag)?,
                "--data-dir" => assign(&mut result.data, value()?.into(), flag)?,
                _ => bail!("unsupported option for the qualified TOML node start"),
            }
        }
        result.utility = if help {
            Some(Utility::Help)
        } else if version {
            Some(Utility::Version)
        } else {
            match command.as_deref().unwrap_or(&["node"]) {
                ["node"] => None,
                ["config"] => {
                    result.config_only = true;
                    None
                }
                ["account", key @ ..] if key.len() <= 1 => {
                    Some(Utility::Account(key.first().copied()))
                }
                ["vrf", key @ ..] if key.len() <= 1 => Some(Utility::Vrf(key.first().copied())),
                _ => bail!("invalid --command name or arguments"),
            }
        };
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn help_and_version_take_precedence_after_option_validation() {
        for words in [
            &["--help", "--command=unknown", "--version"][..],
            &["--version", "--command", "unknown", "--help"],
        ] {
            let flags = StartArgs::parse_words(words.iter().copied()).unwrap();
            assert!(matches!(flags.utility, Some(Utility::Help)));
        }
        let flags = StartArgs::parse_words(["--command=unknown", "--version"].into_iter()).unwrap();
        assert!(matches!(flags.utility, Some(Utility::Version)));

        for (words, expected) in [
            (
                &["--help", "--command"][..],
                "--command requires a command name",
            ),
            (
                &["--help", "--config=a", "b"],
                "--config requires one value",
            ),
            (&["--chain-id=1", "--chain"], "--chain requires one value"),
            (
                &["--version", "--unknown=a", "b"],
                "unsupported option for the qualified TOML node start",
            ),
        ] {
            let error = StartArgs::parse_words(words.iter().copied()).err().unwrap();
            assert_eq!(error.to_string(), expected);
        }
    }
}
