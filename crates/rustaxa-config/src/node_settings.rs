//! Read and validate the node TOML and select the files for existing-state startup.

use crate::arguments::StartArgs;
use crate::network::NetworkOverrides;
use crate::services::LocalLight;
use anyhow::{Context, Result, anyhow, ensure};
use serde::Deserialize;
#[cfg(test)]
use std::fs;
use std::net::IpAddr;
use std::path::{Path, PathBuf};

/// Files and directories selected for the existing full-node route.
/// Relative paths use the working directory of the daemon.
pub(super) struct NodePaths {
    pub config: PathBuf,
    pub genesis: PathBuf,
    pub wallets: Vec<PathBuf>,
    pub data: PathBuf,
    pub config_modified: std::time::SystemTime,
}

impl NodePaths {
    /// Select each input independently under the real UID's default Taraxa directory.
    pub(super) fn select(flags: &StartArgs<'_>, default_data_dir: &Path) -> Result<Self> {
        let base = default_data_dir.parent().unwrap_or(Path::new("."));
        let config = flags
            .config
            .clone()
            .unwrap_or_else(|| base.join("config.toml"));
        let genesis = flags
            .genesis
            .clone()
            .unwrap_or_else(|| base.join("genesis.json"));
        ensure!(!config.as_os_str().is_empty(), "--config requires a path");
        ensure!(!genesis.as_os_str().is_empty(), "--genesis requires a path");
        let wallets = if flags.wallets.is_empty() {
            vec![base.join("wallet.json")]
        } else {
            flags.wallets.clone()
        };
        Ok(Self {
            config,
            genesis,
            wallets,
            data: default_data_dir.to_owned(),
            config_modified: std::time::SystemTime::UNIX_EPOCH,
        })
    }

    pub(super) fn storage(&self) -> PathBuf {
        self.data.join("db")
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct NodeSettings {
    #[serde(default)]
    data_path: PathBuf,
    is_light_node: Option<bool>,
    // Legacy operator settings remain typed so invalid values are rejected.
    #[serde(default = "default_cache_blocks")]
    #[serde(rename = "final_chain_cache_in_blocks")]
    pub _legacy_final_chain_cache_in_blocks: u32,
    #[serde(default = "default_queue_capacity")]
    pub transactions_pool_size: usize,
    #[serde(default)]
    pub blocks_gas_pricer: bool,
    #[serde(default)]
    pub report_malicious_behaviour: bool,
    #[serde(default = "default_dag_proposal_gas")]
    pub propose_dag_gas_limit: u64,
    #[serde(default = "default_pbft_proposal_gas")]
    #[serde(rename = "propose_pbft_gas_limit")]
    pub _legacy_propose_pbft_gas_limit: u64,
    pub network: NetworkSettings,
    #[serde(default)]
    #[serde(rename = "db_config")]
    pub _legacy_db_config: DbSettings,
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
    pub dashboard: Option<DashboardSettings>,
    pub ddos_protection: DdosSettings,
    #[serde(skip)]
    pub worker_threads: u16,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DashboardSettings {
    #[serde(default)]
    pub enabled: bool,
    pub port: Option<u16>,
}

const fn default_blacklist_timeout() -> u16 {
    600
}

const fn default_deep_syncing_threshold() -> u16 {
    10
}

#[derive(Clone, Debug, Deserialize)]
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

/// Severity threshold for a logging profile or target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LogLevel {
    Off,
    Error,
    Warn,
    Info,
    Debug,
    Trace,
}

pub(super) const LOG_LEVEL_ERROR: &str = "logging verbosity must be OFF, ERROR, WARN, INFO, DEBUG, or TRACE. Replace SILENT with OFF and WARNING with WARN";

impl<'de> Deserialize<'de> for LogLevel {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        match value.as_str() {
            "OFF" => Ok(Self::Off),
            "ERROR" => Ok(Self::Error),
            "WARN" => Ok(Self::Warn),
            "INFO" => Ok(Self::Info),
            "DEBUG" => Ok(Self::Debug),
            "TRACE" => Ok(Self::Trace),
            _ => Err(serde::de::Error::custom(LOG_LEVEL_ERROR)),
        }
    }
}

impl LogLevel {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Off => "OFF",
            Self::Error => "ERROR",
            Self::Warn => "WARN",
            Self::Info => "INFO",
            Self::Debug => "DEBUG",
            Self::Trace => "TRACE",
        }
    }
}

/// Format for a console or file sink.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogFormat {
    Compact,
    Json,
}

pub(super) const LOG_FORMAT_ERROR: &str =
    "logging format must be compact or json. Replace Taraxa log format templates";

impl<'de> Deserialize<'de> for LogFormat {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        match value.as_str() {
            "compact" => Ok(Self::Compact),
            "json" => Ok(Self::Json),
            _ => Err(serde::de::Error::custom(LOG_FORMAT_ERROR)),
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct LogChannel {
    pub name: String,
    pub verbosity: Option<LogLevel>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum LogOutput {
    Console {
        format: LogFormat,
    },
    File {
        format: LogFormat,
        file_name: PathBuf,
        max_size: u64,
        rotation_size: u64,
        time_based_rotation: String,
    },
}

impl NodeSettings {
    #[cfg(test)]
    pub(super) fn load(
        flags: &StartArgs<'_>,
        default_data_dir: &Path,
        hardware_threads: u32,
    ) -> Result<(Self, NodePaths)> {
        let mut paths = NodePaths::select(flags, default_data_dir)?;
        let input = fs::read_to_string(&paths.config)?;
        paths.config_modified = fs::metadata(&paths.config)?.modified()?;
        let settings = Self::from_document(&input, flags, &mut paths, hardware_threads)?;
        Ok((settings, paths))
    }

    /// Validate the selected TOML and apply CLI, file and default data paths in order.
    pub(super) fn from_document(
        input: &str,
        flags: &StartArgs<'_>,
        paths: &mut NodePaths,
        hardware_threads: u32,
    ) -> Result<Self> {
        let settings = Self::parse(input, hardware_threads, &flags.network, flags.local_light)
            .with_context(|| format!("node settings at {}", paths.config.display()))?;
        if let Some(data) = flags
            .data
            .as_ref()
            .filter(|path| !path.as_os_str().is_empty())
        {
            paths.data.clone_from(data);
        } else if !settings.data_path.as_os_str().is_empty() {
            paths.data.clone_from(&settings.data_path);
        }
        Ok(settings)
    }

    fn parse(
        input: &str,
        hardware_threads: u32,
        overrides: &NetworkOverrides,
        local_light: LocalLight,
    ) -> Result<Self> {
        local_light.check_legacy_config(input)?;
        let mut settings: Self = toml_edit::de::from_str(input).map_err(|error| {
            // The error display includes the input line. Report the position and
            // missing field without copying arbitrary document contents.
            let message = error.message();
            if let Some(error) = crate::logging::decode_error(message) {
                error
            } else if message.starts_with("missing field `") {
                anyhow!("invalid TOML: {message}")
            } else {
                let offset = error.span().map_or(0, |span| span.start);
                anyhow!("invalid node TOML at byte {offset}")
            }
        })?;
        if let Some(selected) = settings.is_light_node {
            ensure!(
                local_light == LocalLight::Unsupported,
                "unknown node TOML field is_light_node"
            );
            local_light.validate(selected)?;
        }
        ensure!(
            settings.transactions_pool_size >= 30_000,
            "transactions_pool_size must be at least 30000"
        );
        overrides.apply(&mut settings.network)?;
        settings.network.validate(hardware_threads)?;
        Ok(settings)
    }
}

impl NetworkSettings {
    fn validate(&mut self, hardware_threads: u32) -> Result<()> {
        ensure!(
            self.transaction_interval_ms > 0,
            "network.transaction_interval_ms must be greater than zero"
        );
        ensure!(
            self.sync_level_size > 0,
            "network.sync_level_size must be greater than zero"
        );
        ensure!(
            self.ideal_peer_count > 0,
            "network.ideal_peer_count must be greater than zero"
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
        if let Some(dashboard) = &self.dashboard
            && dashboard.enabled
        {
            ensure!(
                dashboard.port.is_some_and(|port| port != 0),
                "network.dashboard.port must be between 1 and 65535 when enabled"
            );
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

#[cfg(test)]
mod tests {
    use super::*;

    const QUALIFIED: &str =
        include_str!("../../../tests/fixtures/node_configuration/qualified_devnet.toml");

    #[test]
    fn qualified_input_selects_cli_data_path_and_preserves_defaults() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/node_configuration/qualified_devnet.toml");
        let args = [
            format!("--config={}", fixture.display()),
            "--wallet=wallet.json".into(),
            "--genesis=genesis.json".into(),
            "--data-dir=data".into(),
        ];
        let (settings, paths) = NodeSettings::load(
            &StartArgs::parse(&args).unwrap(),
            Path::new("unused-default"),
            32,
        )
        .unwrap();
        assert_eq!(paths.config, fixture);
        assert_eq!(paths.genesis, Path::new("genesis.json"));
        assert_eq!(paths.wallets, [PathBuf::from("wallet.json")]);
        assert_eq!(paths.data, Path::new("data"));
        assert_eq!(paths.storage(), Path::new("data/db"));
        assert_eq!(settings.network.packets_processing_threads, 14);
        assert_eq!(settings.network.worker_threads, 16);
        assert_eq!(settings.transactions_pool_size, 200_000);
        assert_eq!(settings.network.rpc.unwrap().threads_num, 2);
        let (_, file_paths) = NodeSettings::load(
            &StartArgs::parse(&args[..3]).unwrap(),
            Path::new("unused-default"),
            32,
        )
        .unwrap();
        assert_eq!(file_paths.data, Path::new("unused-data"));
    }

    #[test]
    fn qualified_input_requires_network_port() {
        let input = QUALIFIED.replace("listen_port = 10002\n", "");
        let rejected = NodeSettings::parse(
            &input,
            32,
            &NetworkOverrides::default(),
            LocalLight::LegacyPlugin,
        )
        .unwrap_err();
        assert!(rejected.to_string().contains("missing field `listen_port`"));
    }
}

#[cfg(test)]
mod endpoint_tests {
    use super::{LocalLight, NetworkOverrides, NodeSettings};

    #[test]
    fn endpoints_are_optional_and_validate_each_present_table() {
        let fixture =
            include_str!("../../../tests/fixtures/node_configuration/qualified_devnet.toml");
        let parse = |input: &str| {
            NodeSettings::parse(
                input,
                32,
                &NetworkOverrides::default(),
                LocalLight::LegacyPlugin,
            )
        };
        let start = fixture.find("[network.rpc]").unwrap();
        let end = fixture.find("[network.ddos_protection]").unwrap();
        let without_endpoints = format!("{}{}", &fixture[..start], &fixture[end..]);
        let network = parse(&without_endpoints).unwrap().network;
        assert!(network.rpc.is_none() && network.graphql.is_none() && network.prometheus.is_none());

        assert!(network.dashboard.is_none());
        let dashboard = |settings| {
            parse(&format!(
                "{without_endpoints}\n[network.dashboard]\n{settings}"
            ))
        };
        assert!(dashboard("enabled = false").is_ok());
        for settings in [
            "enabled = true",
            "enabled = true\nport = 0",
            "enabled = true\nport = 65536",
        ] {
            assert!(dashboard(settings).is_err(), "{settings}");
        }
        assert_eq!(
            dashboard("enabled = true\nport = 8080")
                .unwrap()
                .network
                .dashboard
                .unwrap()
                .port,
            Some(8080)
        );

        for (table, port) in [("rpc", "http_port"), ("graphql", "ws_port")] {
            let section = format!("{without_endpoints}\n[network.{table}]\n");
            assert!(parse(&section).is_err());
            for setting in [
                format!("{port} = 65536"),
                format!("{port} = -1"),
                format!("{port} = 80\nthreads_num = 0"),
                format!("{port} = 80\nthreads_num = 21"),
            ] {
                assert!(parse(&format!("{section}{setting}")).is_err());
            }
            let network = parse(&format!("{section}{port} = 65535")).unwrap().network;
            let endpoint = network.rpc.or(network.graphql).unwrap();
            assert_eq!(endpoint.http_port, (table == "rpc").then_some(u16::MAX));
            assert_eq!(endpoint.ws_port, (table == "graphql").then_some(u16::MAX));
        }
        for settings in [
            "listen_port = 80",
            "listen_port = 65536\npolling_interval_ms = 1000",
        ] {
            assert!(
                parse(&format!(
                    "{without_endpoints}\n[network.prometheus]\n{settings}"
                ))
                .is_err()
            );
        }
    }
}
