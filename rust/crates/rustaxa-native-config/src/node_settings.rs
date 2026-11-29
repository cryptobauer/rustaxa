//! Read and validate the node TOML and select the files for existing-state startup.

use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::Deserialize;
use std::fs;
use std::net::IpAddr;
use std::path::{Path, PathBuf};

/// Files and directories selected for the existing full-node route.
/// Relative paths use the working directory of the daemon.
pub(super) struct NodePaths {
    pub config: PathBuf,
    pub genesis: PathBuf,
    pub wallet: PathBuf,
    pub data: PathBuf,
    pub logs: PathBuf,
}

impl NodePaths {
    pub(super) fn storage(&self) -> PathBuf {
        self.data.join("db")
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct NodeSettings {
    #[serde(default)]
    data_path: PathBuf,
    #[serde(default = "default_cache_blocks")]
    pub final_chain_cache_in_blocks: u32,
    #[serde(default = "default_queue_capacity")]
    pub transactions_pool_size: usize,
    #[serde(default)]
    pub blocks_gas_pricer: bool,
    #[serde(default)]
    pub report_malicious_behaviour: bool,
    #[serde(default = "default_dag_proposal_gas")]
    pub propose_dag_gas_limit: u64,
    #[serde(default = "default_pbft_proposal_gas")]
    pub propose_pbft_gas_limit: u64,
    pub network: NetworkSettings,
    #[serde(default)]
    pub db_config: DbSettings,
    #[serde(default)]
    pub logging: LoggingSettings,
}

const fn default_cache_blocks() -> u32 {
    5
}

const fn default_queue_capacity() -> usize {
    200_000
}

const fn default_dag_proposal_gas() -> u64 {
    31_500_000
}

const fn default_pbft_proposal_gas() -> u64 {
    315_000_000
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct DbSettings {
    pub db_snapshot_each_n_pbft_block: u32,
    pub db_max_snapshots: u32,
    pub db_max_open_files: u32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct NetworkSettings {
    pub listen_ip: IpAddr,
    #[serde(default)]
    pub public_ip: String,
    pub listen_port: u16,
    pub transaction_interval_ms: u16,
    pub ideal_peer_count: u16,
    pub max_peer_count: u16,
    pub sync_level_size: u16,
    pub packets_processing_threads: u16,
    #[serde(default = "default_blacklist_timeout")]
    pub peer_blacklist_timeout: u16,
    #[serde(default)]
    pub disable_peer_blacklist: bool,
    #[serde(default = "default_deep_syncing_threshold")]
    pub deep_syncing_threshold: u16,
    #[serde(default)]
    pub boot_nodes: Vec<BootPeer>,
    #[serde(default)]
    pub priority_nodes: Vec<String>,
    pub rpc: Option<ConnectionSettings>,
    pub graphql: Option<ConnectionSettings>,
    pub prometheus: Option<MetricsSettings>,
    pub ddos_protection: DdosSettings,
    #[serde(skip)]
    pub worker_threads: u16,
}

const fn default_blacklist_timeout() -> u16 {
    600
}

const fn default_deep_syncing_threshold() -> u16 {
    10
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct BootPeer {
    pub id: String,
    pub ip: String,
    pub port: u16,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ConnectionSettings {
    pub http_port: Option<u16>,
    pub ws_port: Option<u16>,
    #[serde(default = "default_rpc_threads")]
    pub threads_num: u16,
}

const fn default_rpc_threads() -> u16 {
    2
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct MetricsSettings {
    pub listen_port: u16,
    pub polling_interval_ms: u16,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DdosSettings {
    pub vote_accepting_periods: u64,
    pub vote_accepting_rounds: u64,
    pub vote_accepting_steps: u64,
    pub log_packets_stats: bool,
    pub packets_stats_time_period_ms: u32,
    pub peer_max_packets_processing_time_us: u32,
    pub peer_max_packets_queue_size_limit: u32,
    pub max_packets_queue_size: u32,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct LoggingSettings {
    pub log_path: Option<PathBuf>,
    pub configurations: Vec<LogProfile>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct LogProfile {
    pub name: String,
    pub on: bool,
    pub verbosity: LogLevel,
    #[serde(default)]
    pub channels: Vec<LogChannel>,
    #[serde(default)]
    pub outputs: Vec<LogOutput>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
#[repr(i8)]
pub(super) enum LogLevel {
    Silent = -1,
    Error = 0,
    Warning = 1,
    Info = 2,
    Debug = 3,
    Trace = 4,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct LogChannel {
    pub name: String,
    pub verbosity: Option<LogLevel>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum LogOutput {
    Console {
        format: String,
    },
    File {
        format: String,
        file_name: PathBuf,
        max_size: u64,
        rotation_size: u64,
        time_based_rotation: String,
    },
}

impl NodeSettings {
    /// Select one TOML file, genesis, wallet, and data directory.
    /// This route requires explicit input paths and never writes the files.
    pub(super) fn load(
        args: &[String],
        default_data_dir: &Path,
        hardware_threads: u32,
    ) -> Result<(Self, NodePaths)> {
        let flags = StartArgs::parse(args)?;
        let config = required_path(flags.config, "--config")?;
        let genesis = required_path(flags.genesis, "--genesis")?;
        let wallet = required_path(flags.wallet, "--wallet")?;
        let input = fs::read_to_string(&config)
            .with_context(|| format!("cannot read node settings at {}", config.display()))?;
        let mut settings = Self::parse(&input, hardware_threads)
            .with_context(|| format!("node settings at {}", config.display()))?;
        let data = flags
            .data
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| std::mem::take(&mut settings.data_path));
        let data = if data.as_os_str().is_empty() {
            default_data_dir.into()
        } else {
            data
        };
        let logs = settings
            .logging
            .log_path
            .clone()
            .unwrap_or_else(|| data.join("logs"));
        Ok((
            settings,
            NodePaths {
                config,
                genesis,
                wallet,
                data,
                logs,
            },
        ))
    }

    fn parse(input: &str, hardware_threads: u32) -> Result<Self> {
        let mut settings: Self = toml_edit::de::from_str(input).map_err(|error| {
            // The error display includes the input line. Report the position and
            // missing field without copying arbitrary document contents.
            let message = error.message();
            if message.starts_with("missing field `") {
                anyhow!("invalid TOML: {message}")
            } else {
                let offset = error.span().map_or(0, |span| span.start);
                anyhow!("invalid node TOML at byte {offset}")
            }
        })?;
        ensure!(
            settings.transactions_pool_size >= 30_000,
            "transactions_pool_size must be at least 30000"
        );
        settings.network.validate(hardware_threads)?;
        Ok(settings)
    }
}

impl NetworkSettings {
    fn validate(&mut self, hardware_threads: u32) -> Result<()> {
        ensure!(
            self.boot_nodes.is_empty() && self.priority_nodes.is_empty(),
            "peer lists are unsupported for the qualified local start"
        );
        ensure!(
            self.transaction_interval_ms > 0,
            "network.transaction_interval_ms must be greater than zero"
        );
        ensure!(
            self.sync_level_size > 0,
            "network.sync_level_size must be greater than zero"
        );
        self.worker_threads = (hardware_threads / 2).clamp(1, u16::MAX.into()) as u16;
        if u32::from(self.packets_processing_threads) > hardware_threads {
            self.packets_processing_threads = hardware_threads.max(3) as u16;
        }
        ensure!(
            (3..=30).contains(&self.packets_processing_threads),
            "network.packets_processing_threads must be between 3 and 30"
        );
        for (table, endpoint) in [("rpc", &self.rpc), ("graphql", &self.graphql)] {
            if let Some(endpoint) = endpoint {
                ensure!(
                    endpoint.http_port.is_some() || endpoint.ws_port.is_some(),
                    "network.{table} requires an HTTP or WebSocket port"
                );
                ensure!(
                    (1..=20).contains(&endpoint.threads_num),
                    "network.{table}.threads_num must be between 1 and 20"
                );
            }
        }
        self.ddos_protection.validate()
    }
}

impl DdosSettings {
    fn validate(&self) -> Result<()> {
        ensure!(
            self.peer_max_packets_queue_size_limit == 0
                || self.peer_max_packets_processing_time_us > 0,
            "network.ddos_protection requires a processing time when a peer queue limit is configured"
        );
        ensure!(
            (!self.log_packets_stats && self.peer_max_packets_queue_size_limit == 0)
                || self.packets_stats_time_period_ms > 0,
            "network.ddos_protection requires a packet statistics period"
        );
        Ok(())
    }
}

#[derive(Default)]
struct StartArgs {
    config: Option<PathBuf>,
    genesis: Option<PathBuf>,
    wallet: Option<PathBuf>,
    data: Option<PathBuf>,
    chain: Option<u64>,
}

impl StartArgs {
    fn parse(args: &[String]) -> Result<Self> {
        let mut result = Self::default();
        let mut args = args.iter().map(String::as_str);
        while let Some(argument) = args.next() {
            let (flag, value) = argument
                .split_once('=')
                .map_or((argument, None), |(flag, value)| (flag, Some(value)));
            let value = value
                .or_else(|| args.next().filter(|value| !value.starts_with("--")))
                .ok_or_else(|| anyhow!("{flag} requires a value"))?;
            if matches!(flag, "--chain" | "--chain-id") {
                ensure!(result.chain.is_none(), "select only one chain");
                result.chain = Some(if flag == "--chain" {
                    crate::genesis::presets::named_chain(value)?
                } else {
                    value
                        .parse::<u32>()
                        .context("--chain-id requires an unsigned 32-bit integer")?
                        .into()
                });
                continue;
            }
            let destination = match flag {
                "--config" => &mut result.config,
                "--genesis" => &mut result.genesis,
                "--wallet" => &mut result.wallet,
                "--data-dir" => &mut result.data,
                _ => bail!("unsupported option for the qualified TOML node start"),
            };
            ensure!(destination.is_none(), "duplicate {flag}");
            *destination = Some(PathBuf::from(value));
        }
        Ok(result)
    }
}

fn required_path(input: Option<PathBuf>, flag: &str) -> Result<PathBuf> {
    input
        .filter(|path| !path.as_os_str().is_empty())
        .ok_or_else(|| anyhow!("{flag} requires a path"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const QUALIFIED: &str =
        include_str!("../../../../tests/py/fixtures/node_configuration/qualified_devnet.toml");

    #[test]
    fn qualified_input_selects_cli_data_path_and_preserves_defaults() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../tests/py/fixtures/node_configuration/qualified_devnet.toml");
        let args = [
            format!("--config={}", fixture.display()),
            "--wallet=wallet.json".into(),
            "--genesis=genesis.json".into(),
            "--data-dir=data".into(),
        ];
        let (settings, paths) = NodeSettings::load(&args, Path::new("unused-default"), 32).unwrap();
        assert_eq!(paths.config, fixture);
        assert_eq!(paths.genesis, Path::new("genesis.json"));
        assert_eq!(paths.wallet, Path::new("wallet.json"));
        assert_eq!(paths.data, Path::new("data"));
        assert_eq!(paths.logs, Path::new("data/logs"));
        assert_eq!(paths.storage(), Path::new("data/db"));
        assert_eq!(settings.network.packets_processing_threads, 14);
        assert_eq!(settings.network.worker_threads, 16);
        assert_eq!(settings.transactions_pool_size, 200_000);
        assert_eq!(settings.network.rpc.unwrap().threads_num, 2);
        let (_, file_paths) =
            NodeSettings::load(&args[..3], Path::new("unused-default"), 32).unwrap();
        assert_eq!(file_paths.data, Path::new("unused-data"));
    }

    #[test]
    fn qualified_input_requires_network_port() {
        let input = QUALIFIED.replace("listen_port = 10002\n", "");
        let rejected = NodeSettings::parse(&input, 32).unwrap_err();
        assert!(rejected.to_string().contains("missing field `listen_port`"));
    }
}
