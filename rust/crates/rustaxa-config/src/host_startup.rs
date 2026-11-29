//! Resolve inputs before the C++ host or the Rust owner starts services.

use crate::SelectedProductionConfig;
use crate::arguments::StartArgs;
use crate::ffi::{
    HostConnection, HostDdos, HostMetrics, HostNetwork, HostStartupSettings, ProcessArgument,
    StartupVersion,
};
use crate::logging::LoggingReload;
use crate::operator_files::{self, PreparedFiles};
#[cfg(feature = "production_integration_test")]
use crate::{NativeSelectedProductionConfig, bind_selected_production_config, ffi::BorrowedVrfKey};
use anyhow::{Context, Result, ensure};
use std::path::{Path, PathBuf};
use zeroize::{Zeroize, Zeroizing};

/// Validated snapshot and consumable private input for the existing-store owner.
pub struct ProductionStartup {
    selected: Box<SelectedProductionConfig>,
    concrete_path: PathBuf,
    vrf_keys: Vec<Zeroizing<[u8; 64]>>,
}

// SAFETY: This is the opaque Rust type declared as rustaxa::ProductionStartup
// by the rustaxa-config bridge. The application bridge consumes the same Box.
unsafe impl cxx::ExternType for ProductionStartup {
    type Id = cxx::type_id!("rustaxa::ProductionStartup");
    type Kind = cxx::kind::Opaque;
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
    node_keys: Vec<Option<Zeroizing<[u8; 32]>>>,
    production: Option<Box<ProductionStartup>>,
}

impl HostStartup {
    #[cfg(feature = "production_integration_test")]
    pub(crate) fn fixture_node_settings(&self) -> &crate::ffi::FixtureNodeSettings {
        &self.fixture
    }

    /// Transfers the file watcher to the logging host exactly once.
    pub(crate) fn take_logging_reload(&mut self) -> Result<Box<LoggingReload>> {
        Ok(Box::new(
            self.logging_reload
                .take()
                .context("logging reload already taken")?,
        ))
    }

    pub(crate) fn host_settings(&self) -> &HostStartupSettings {
        &self.public
    }

    pub(crate) fn take_node_key(&mut self, index: usize, output: &mut [u8]) -> Result<()> {
        ensure!(output.len() == 32, "invalid host node key buffer");
        let key = self
            .node_keys
            .get_mut(index)
            .context("node key index out of range")?
            .take()
            .context("node key already consumed")?;
        output.copy_from_slice(key.as_slice());
        Ok(())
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
        .map(|wallet| (Some(wallet.node_secret), wallet.vrf_secret))
        .unzip();
    Ok(Some(Box::new(HostStartup {
        #[cfg(feature = "production_integration_test")]
        fixture,
        public,
        logging_reload: Some(logging_reload),
        node_keys,
        production: Some(Box::new(ProductionStartup {
            selected: Box::new(selected),
            concrete_path: paths.storage().join("state_db"),
            vrf_keys,
        })),
    })))
}

/// Result of daemon dispatch. Only a node invocation owns startup inputs.
pub(crate) struct NodeCommand(Option<Box<HostStartup>>);

impl NodeCommand {
    pub(crate) fn starts_node(&self) -> bool {
        self.0.is_some()
    }

    pub(crate) fn take_startup(&mut self) -> Result<Box<HostStartup>> {
        self.0.take().context("command has no pending node startup")
    }
}

pub(crate) fn run_process_command(
    arguments: &mut [ProcessArgument<'_>],
    version_json: &str,
    hardware_threads: u32,
    version: StartupVersion,
) -> Result<Box<NodeCommand>> {
    // An invalid utility command can contain a positional private key.
    let clear_all = arguments.iter().any(|arg| {
        matches!(
            arg.bytes.split(|byte| *byte == b'=').next(),
            Some(b"--help" | b"--version" | b"--command")
        )
    });
    let mut cleanup = ProcessSecrets {
        arguments,
        clear_all,
    };
    let words = cleanup
        .arguments
        .iter()
        .map(|arg| std::str::from_utf8(arg.bytes).context("daemon arguments must be UTF-8"))
        .collect::<Result<Vec<_>>>()?;
    let flags = StartArgs::parse_words(words.into_iter())?;
    if let Some(command) = flags.utility {
        crate::utility::execute(command, version_json)?;
        return Ok(Box::new(NodeCommand(None)));
    }
    cleanup.clear_all = false;
    let data = crate::passwd_home::default_data_dir()?;
    resolve_node(flags, &data, hardware_threads, version)
        .map(|startup| Box::new(NodeCommand(startup)))
        .map_err(|error| anyhow::anyhow!("{error:#}"))
}

struct ProcessSecrets<'a, 'b> {
    arguments: &'a mut [ProcessArgument<'b>],
    clear_all: bool,
}

impl Drop for ProcessSecrets<'_, '_> {
    fn drop(&mut self) {
        let mut secret_value = false;
        for argument in self.arguments.iter_mut() {
            let bytes = &mut *argument.bytes;
            if self.clear_all {
                bytes.zeroize();
                continue;
            }
            if secret_value && !bytes.starts_with(b"--") {
                bytes.zeroize();
                secret_value = false;
                continue;
            }
            secret_value = matches!(&*bytes, b"--node-secret" | b"--vrf-secret");
            for prefix in [b"--node-secret=".as_slice(), b"--vrf-secret="] {
                if bytes.starts_with(prefix) {
                    bytes[prefix.len()..].zeroize();
                }
            }
        }
    }
}

#[cfg(feature = "production_integration_test")]
pub(crate) fn import_fixture_startup(
    source: cxx::UniquePtr<NativeSelectedProductionConfig>,
    concrete_path: String,
    keys: &[BorrowedVrfKey<'_>],
) -> Result<Box<ProductionStartup>> {
    let selected = bind_selected_production_config(source)?;
    let vrf_keys = keys
        .iter()
        .map(|key| {
            let mut bytes = Zeroizing::new([0; 64]);
            ensure!(
                key.bytes.len() == bytes.len(),
                "invalid native VRF key length"
            );
            bytes.copy_from_slice(key.bytes);
            Ok(bytes)
        })
        .collect::<Result<_>>()?;
    Ok(Box::new(ProductionStartup {
        selected,
        concrete_path: concrete_path.into(),
        vrf_keys,
    }))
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
            .map(|peer| crate::ffi::HostBootPeer {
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
