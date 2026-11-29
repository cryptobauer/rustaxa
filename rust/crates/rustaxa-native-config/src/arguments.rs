//! Options for the explicit existing-state daemon invocation.

use crate::genesis::presets;
use crate::wallet::WalletOverrides;
use anyhow::{Context, Result, anyhow, bail, ensure};
use std::path::PathBuf;

#[derive(Default)]
pub(super) struct StartArgs<'a> {
    pub config: Option<PathBuf>,
    pub genesis: Option<PathBuf>,
    pub wallets: Vec<PathBuf>,
    pub data: Option<PathBuf>,
    pub chain: Option<u64>,
    pub keys: WalletOverrides<'a>,
}

impl<'a> StartArgs<'a> {
    pub(super) fn parse(args: &'a [String]) -> Result<Self> {
        let mut result = Self::default();
        let mut args = args.iter().map(String::as_str).peekable();
        while let Some(argument) = args.next() {
            let (flag, attached) = argument
                .split_once('=')
                .map_or((argument, None), |(flag, value)| (flag, Some(value)));
            match flag {
                "--config" | "--genesis" | "--wallet" | "--data-dir" | "--chain" | "--chain-id"
                | "--node-secret" | "--vrf-secret" => {}
                _ => bail!("unsupported option for the qualified TOML node start"),
            }
            let value = attached
                .or_else(|| args.next_if(|value| !value.starts_with("--")))
                .ok_or_else(|| anyhow!("{flag} requires a value"))?;
            match flag {
                "--wallet" => {
                    ensure!(result.wallets.is_empty(), "duplicate --wallet");
                    for path in std::iter::once(value).chain(std::iter::from_fn(|| {
                        args.next_if(|value| !value.starts_with("--"))
                    })) {
                        ensure!(!path.is_empty(), "--wallet requires a path");
                        result.wallets.push(path.into());
                    }
                }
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

fn assign<T>(target: &mut Option<T>, value: T, flag: &str) -> Result<()> {
    ensure!(target.is_none(), "duplicate {flag}");
    *target = Some(value);
    Ok(())
}
