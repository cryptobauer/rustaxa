//! Resolve operator inputs before the node host starts services.

use crate::SelectedProductionConfig;
use crate::arguments::StartArgs;
use crate::logging::LoggingReload;
use crate::model::{
    HostBootPeer, HostConnection, HostDdos, HostMetrics, HostNetwork, HostStartupSettings,
    StartupVersion,
};
use crate::operator_files::{self, PreparedFiles};
use crate::services::LocalLight;
use anyhow::{Context, Result, ensure};
use std::path::{Path, PathBuf};
use zeroize::{Zeroize, Zeroizing};

/// Validated snapshot and consumable private input for the existing-store owner.
pub struct ProductionStartup {
    pub(crate) selected: Box<SelectedProductionConfig>,
    pub(crate) concrete_path: PathBuf,
    pub(crate) vrf_keys: Vec<Zeroizing<[u8; 64]>>,
}

impl ProductionStartup {
    /// Takes the immutable snapshot, concrete state path, and ordered VRF input.
    pub fn into_parts(
        self,
    ) -> (
        Box<SelectedProductionConfig>,
        PathBuf,
        Vec<Zeroizing<[u8; 64]>>,
    ) {
        (self.selected, self.concrete_path, self.vrf_keys)
    }
}

/// A validated host view and its single-use startup inputs.
pub struct HostStartup {
    #[cfg(feature = "production_integration_test")]
    fixture: crate::ffi::FixtureNodeSettings,
    public: HostStartupSettings,
    logging_reload: Option<LoggingReload>,
    node_keys: Option<Vec<Zeroizing<[u8; 32]>>>,
    production: Option<Box<ProductionStartup>>,
}

impl HostStartup {
    #[cfg(feature = "production_integration_test")]
    pub(crate) fn fixture_node_settings(&self) -> &crate::ffi::FixtureNodeSettings {
        &self.fixture
    }

    /// Transfers the file watcher to the logging host exactly once.
    pub fn take_logging_reload(&mut self) -> Result<Box<LoggingReload>> {
        Ok(Box::new(
            self.logging_reload
                .take()
                .context("logging reload already taken")?,
        ))
    }

    /// Borrows the public settings for the selected node.
    pub fn host_settings(&self) -> &HostStartupSettings {
        &self.public
    }

    #[cfg(feature = "legacy_cxx")]
    pub(crate) fn take_node_key(&mut self, index: usize, output: &mut [u8]) -> Result<()> {
        ensure!(output.len() == 32, "invalid host node key buffer");
        let key = self
            .node_keys
            .as_mut()
            .context("node keys already consumed")?
            .get_mut(index)
            .context("node key index out of range")?;
        // A valid wallet key is nonzero. Clear a transferred key in place.
        ensure!(**key != [0; 32], "node key already consumed");
        output.copy_from_slice(key.as_slice());
        key.zeroize();
        Ok(())
    }

    /// Takes all node keys in wallet order. A repeated or partial handoff fails.
    pub fn take_node_keys(&mut self) -> Result<Vec<Zeroizing<[u8; 32]>>> {
        #[cfg(feature = "legacy_cxx")]
        ensure!(
            self.node_keys.iter().flatten().all(|key| **key != [0; 32]),
            "node keys already consumed"
        );
        self.node_keys.take().context("node keys already consumed")
    }

    /// Takes the selected input for store qualification. A repeated call fails.
    pub fn take_production_startup(&mut self) -> Result<Box<ProductionStartup>> {
        self.production
            .take()
            .context("production startup already consumed")
    }
}

/// Validates TOML, genesis and ordered wallets before committing operator file writes
/// and applying requested maintenance. Returns startup inputs for a node or None
/// for a completed config command. Clears the argument strings, including on error.
pub fn resolve_existing_node(
    args: &mut [String],
    default_data_dir: &str,
    hardware_threads: u32,
    version: StartupVersion,
) -> Result<Option<Box<HostStartup>>> {
    let args = Zeroizing::new(args.iter_mut().map(std::mem::take).collect::<Vec<_>>());
    let flags = StartArgs::parse(&args)?;
    ensure!(
        flags.utility.is_none(),
        "utility command cannot start a node"
    );
    resolve_node(
        flags,
        Path::new(default_data_dir),
        hardware_threads,
        version,
    )
}

fn resolve_node(
    flags: StartArgs<'_>,
    default_data_dir: &Path,
    hardware_threads: u32,
    version: StartupVersion,
) -> Result<Option<Box<HostStartup>>> {
    flags.maintenance.validate(flags.config_only)?;
    let PreparedFiles {
        mut settings,
        paths,
        genesis,
        wallets,
        writes,
    } = operator_files::prepare(&flags, default_data_dir, hardware_threads)?;
    let plugins = flags
        .services
        .select(&genesis.forks.cacti, settings.network.rpc.as_mut())?;
    let identities: Vec<_> = wallets
        .iter()
        .map(|wallet| wallet.identity.clone())
        .collect();
    let selected =
        SelectedProductionConfig::select(&genesis, &settings, &paths, &version, identities)?;
    let logging_reload = LoggingReload::new(&paths, flags.logging);
    let data_path = path_string(&paths.data)?;
    let logging = logging_reload.project(settings.logging)?;
    let pool_size = settings
        .transactions_pool_size
        .try_into()
        .context("transactions_pool_size is too large")?;
    writes.commit()?;
    flags.maintenance.apply(&paths)?;
    if flags.config_only {
        return Ok(None);
    }
    #[cfg(feature = "production_integration_test")]
    let fixture = crate::ffi::FixtureNodeSettings {
        final_chain_cache_in_blocks: settings._legacy_final_chain_cache_in_blocks,
        propose_pbft_gas_limit: settings._legacy_propose_pbft_gas_limit,
        db_snapshot_each_n_pbft_block: settings._legacy_db_config.db_snapshot_each_n_pbft_block,
        db_max_snapshots: settings._legacy_db_config.db_max_snapshots,
        db_max_open_files: settings._legacy_db_config.db_max_open_files,
    };
    let public = HostStartupSettings {
        plugins,
        data_path,
        storage_path: selected.bootstrap().storage_path.clone(),
        network: host_network(settings.network),
        logging,
        transactions_pool_size: pool_size,
        chain_id: genesis.chain_id,
        storage_genesis_hash: selected.bootstrap().storage_genesis,
        dag_gas_limit: genesis.dag_gas_limit,
        delegation_delay: genesis.dpos.delegation_delay,
        signed_dag_block: genesis.signed_dag_rlp(),
        wallets: selected.bootstrap().signing_identities.clone(),
    };
    let (node_keys, vrf_keys) = wallets
        .into_iter()
        .map(|wallet| (wallet.node_secret, wallet.vrf_secret))
        .unzip();
    Ok(Some(Box::new(HostStartup {
        #[cfg(feature = "production_integration_test")]
        fixture,
        public,
        logging_reload: Some(logging_reload),
        node_keys: Some(node_keys),
        production: Some(Box::new(ProductionStartup {
            selected: Box::new(selected),
            concrete_path: paths.storage().join("state_db"),
            vrf_keys,
        })),
    })))
}

/// Dispatches mutable daemon arguments after the executable name. Utility
/// commands write to stdout. Config and utility commands return None upon
/// completion, and node commands return the selected startup inputs. Clears
/// private key bytes in the original argument buffers, including on error.
/// Explicit local Light selection returns an error before any file changes.
pub fn resolve_process_arguments(
    arguments: &mut [impl AsMut<[u8]>],
    version_json: &str,
    hardware_threads: u32,
    version: StartupVersion,
) -> Result<Option<Box<HostStartup>>> {
    resolve_arguments(
        arguments,
        version_json,
        hardware_threads,
        version,
        LocalLight::Unsupported,
    )
}

pub(crate) fn resolve_arguments(
    arguments: &mut [impl AsMut<[u8]>],
    version_json: &str,
    hardware_threads: u32,
    version: StartupVersion,
    local_light: LocalLight,
) -> Result<Option<Box<HostStartup>>> {
    // An invalid utility command can contain a positional private key.
    let clear_all = arguments.iter_mut().any(|arg| {
        matches!(
            arg.as_mut().split(|byte| *byte == b'=').next(),
            Some(b"--help" | b"--version" | b"--command")
        )
    });
    let mut cleanup = ProcessSecrets {
        arguments,
        clear_all,
    };
    let words = cleanup
        .arguments
        .iter_mut()
        .map(|arg| std::str::from_utf8(arg.as_mut()).context("daemon arguments must be UTF-8"))
        .collect::<Result<Vec<_>>>()?;
    let mut flags = StartArgs::parse_words(words.into_iter())?;
    flags.local_light = local_light;
    local_light.validate(flags.services.local_light_selected())?;
    if flags.utility.is_none() {
        cleanup.clear_all = false;
    }
    dispatch(flags, version_json, hardware_threads, version)
}

struct ProcessSecrets<'a, Argument: AsMut<[u8]>> {
    arguments: &'a mut [Argument],
    clear_all: bool,
}

impl<Argument: AsMut<[u8]>> Drop for ProcessSecrets<'_, Argument> {
    fn drop(&mut self) {
        let mut secret_values = false;
        for argument in self.arguments.iter_mut() {
            let bytes = argument.as_mut();
            if self.clear_all {
                bytes.zeroize();
                continue;
            }
            if bytes.starts_with(b"--") {
                let mut fields = bytes.splitn_mut(2, |byte| *byte == b'=');
                secret_values = matches!(
                    fields.next().as_deref(),
                    Some(b"--node-secret" | b"--vrf-secret")
                );
                if secret_values && let Some(value) = fields.next() {
                    value.zeroize();
                }
            } else if secret_values {
                bytes.zeroize();
            }
        }
    }
}

fn dispatch(
    flags: StartArgs<'_>,
    version_json: &str,
    hardware_threads: u32,
    version: StartupVersion,
) -> Result<Option<Box<HostStartup>>> {
    if let Some(command) = flags.utility {
        crate::utility::execute(command, version_json, flags.local_light)?;
        return Ok(None);
    }
    let data = crate::passwd_home::default_data_dir()?;
    resolve_node(flags, &data, hardware_threads, version)
        .map_err(|error| anyhow::anyhow!("{error:#}"))
}

fn host_network(network: crate::node_settings::NetworkSettings) -> HostNetwork {
    let ddos = network.ddos_protection;
    let connections = |setting: Option<crate::node_settings::ConnectionSettings>| {
        setting
            .into_iter()
            .map(|value| HostConnection {
                has_http: value.http_port.is_some(),
                http_port: value.http_port.unwrap_or_default(),
                has_ws: value.ws_port.is_some(),
                ws_port: value.ws_port.unwrap_or_default(),
                threads: value.threads_num,
            })
            .collect()
    };
    HostNetwork {
        boot_nodes: network
            .boot_nodes
            .into_iter()
            .map(|peer| HostBootPeer {
                id: peer.id,
                ip: peer.ip,
                port: peer.port,
            })
            .collect(),
        priority_nodes: network.priority_nodes,
        listen_ip: network.listen_ip.to_string(),
        public_ip: network.public_ip,
        listen_port: network.listen_port,
        transaction_interval_ms: network.transaction_interval_ms,
        ideal_peer_count: network.ideal_peer_count,
        max_peer_count: network.max_peer_count,
        sync_level_size: network.sync_level_size,
        worker_threads: network.worker_threads,
        packets_processing_threads: network.packets_processing_threads,
        peer_blacklist_timeout: network.peer_blacklist_timeout,
        disable_peer_blacklist: network.disable_peer_blacklist,
        deep_syncing_threshold: network.deep_syncing_threshold,
        rpc: connections(network.rpc),
        graphql: connections(network.graphql),
        prometheus: network
            .prometheus
            .into_iter()
            .map(|value| HostMetrics {
                port: value.listen_port,
                polling_interval_ms: value.polling_interval_ms,
            })
            .collect(),
        ddos: HostDdos {
            vote_accepting_periods: ddos.vote_accepting_periods,
            vote_accepting_rounds: ddos.vote_accepting_rounds,
            vote_accepting_steps: ddos.vote_accepting_steps,
            log_packets_stats: ddos.log_packets_stats,
            packets_stats_time_period_ms: ddos.packets_stats_time_period_ms,
            peer_max_packets_processing_time_us: ddos.peer_max_packets_processing_time_us,
            peer_max_packets_queue_size_limit: ddos.peer_max_packets_queue_size_limit,
            max_packets_queue_size: ddos.max_packets_queue_size,
        },
    }
}

pub(super) fn path_string(path: &Path) -> Result<String> {
    path.to_str()
        .map(str::to_owned)
        .context("selected path must be UTF-8")
}

#[cfg(test)]
mod tests;
