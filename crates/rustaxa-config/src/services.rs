//! Select built-in plugins and their public options for App initialization.

use crate::arguments::{assign, single_value};
use crate::genesis::forks::Cacti;
use crate::model::HostPlugins;
use crate::node_settings::ConnectionSettings;
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use std::collections::BTreeSet;

pub(super) const UNSUPPORTED_LIGHT: &str = "Local Light mode is not supported by the Cargo validator (--light, --plugins light, or is_light_node = true)";

/// Selects which daemon can activate the existing local Light plugin.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum LocalLight {
    #[default]
    LegacyPlugin,
    Unsupported,
}

impl LocalLight {
    pub(super) fn validate(self, selected: bool) -> Result<()> {
        ensure!(
            self != Self::Unsupported || !selected,
            "{UNSUPPORTED_LIGHT}"
        );
        Ok(())
    }

    /// Report explicit Light selection in an old JSON input before TOML validation.
    pub(super) fn check_legacy_config(self, input: &str) -> Result<()> {
        if self == Self::Unsupported && input.trim_start().starts_with('{') {
            #[derive(Deserialize)]
            struct LegacyConfig {
                #[serde(default)]
                is_light_node: bool,
            }
            self.validate(
                serde_json::from_str::<LegacyConfig>(input)
                    .is_ok_and(|config| config.is_light_node),
            )?;
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct ServicesArgs {
    plugins: Option<BTreeSet<String>>,
    light: bool,
    rpc_threads: Option<u16>,
    test_rpc: bool,
    debug_rpc: bool,
    history: Option<u32>,
    no_state_db_pruning: bool,
    no_live_cleanup: bool,
}

impl ServicesArgs {
    pub(super) fn local_light_selected(&self) -> bool {
        self.light
            || self
                .plugins
                .as_ref()
                .is_some_and(|names| names.contains("light"))
    }

    pub(super) fn parse_option(&mut self, flag: &str, values: &[&str]) -> Result<bool> {
        match flag {
            "--plugins" => {
                ensure!(!values.is_empty(), "--plugins requires a plugin name");
                let active = self.plugins.get_or_insert_with(BTreeSet::new);
                for &name in values {
                    ensure!(
                        matches!(name, "RPC" | "light"),
                        "unknown plugin in --plugins"
                    );
                    active.insert(name.to_owned());
                }
            }
            "--rpc.threads" | "--light.history" => {
                let value = single_value(flag, values)?
                    .parse::<u32>()
                    .with_context(|| format!("{flag} requires an unsigned 32-bit integer"))?;
                if flag == "--rpc.threads" {
                    ensure!(value <= 20, "--rpc.threads must be at most 20");
                    assign(&mut self.rpc_threads, value as u16, flag)?;
                } else {
                    assign(&mut self.history, value, flag)?;
                }
            }
            "--light"
            | "--rpc.debug"
            | "--rpc.enable-test-rpc"
            | "--light.no_state_db_pruning"
            | "--light.no_live_cleanup" => {
                ensure!(values.is_empty(), "{flag} takes no value");
                let switch = match flag {
                    "--light" => &mut self.light,
                    "--rpc.debug" => &mut self.debug_rpc,
                    "--rpc.enable-test-rpc" => &mut self.test_rpc,
                    "--light.no_state_db_pruning" => &mut self.no_state_db_pruning,
                    _ => &mut self.no_live_cleanup,
                };
                ensure!(!*switch, "duplicate {flag}");
                *switch = true;
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// Compute Light retention from the selected Cacti timing. App applies these
    /// options after the production owner has captured its bootstrap settings.
    pub(super) fn select(
        self,
        cacti: &Cacti,
        rpc: Option<&mut ConnectionSettings>,
    ) -> Result<HostPlugins> {
        let mut active = self
            .plugins
            .unwrap_or_else(|| BTreeSet::from(["RPC".into()]));
        if self.light {
            active.insert("light".into());
        }
        if let (Some(endpoint), Some(threads)) =
            (rpc, self.rpc_threads.filter(|threads| *threads > 0))
        {
            endpoint.threads_num = threads;
        }
        let mut light_history = 0;
        if active.contains("light") {
            let block_ms = cacti
                .lambda_min
                .checked_mul(2)
                .and_then(|lambda| lambda.checked_add(cacti.consensus_delay))
                .filter(|value| *value != 0)
                .context("invalid Cacti block duration for light history")?;
            let minimum = 86_400_000 / block_ms;
            light_history = self.history.map(u64::from).unwrap_or(minimum);
            ensure!(
                light_history >= minimum,
                "light.history must be at least {minimum} blocks"
            );
        }
        Ok(HostPlugins {
            active: active.into_iter().collect(),
            test_rpc: self.test_rpc,
            debug_rpc: self.debug_rpc,
            light_history,
            state_db_pruning: !self.no_state_db_pruning,
            live_cleanup: !self.no_live_cleanup,
        })
    }
}
