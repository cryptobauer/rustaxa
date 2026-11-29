//! Resolve inputs before the C++ host or the Rust owner starts services.

use crate::arguments::StartArgs;
use crate::ffi::{
    BorrowedVrfKey, HostConnection, HostDdos, HostLogChannel, HostLogProfile, HostLogSink,
    HostMetrics, HostNetwork, HostStartupSettings, ProcessArgument, StartupVersion,
};
use crate::genesis::Genesis;
use crate::node_settings::{LogOutput, NodePaths, NodeSettings};
use crate::wallet::Wallet;
use crate::{
    NativeSelectedProductionConfig, SelectedProductionConfig, bind_selected_production_config,
};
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
// by the native-config bridge. The application bridge consumes the same Box.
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
    public: HostStartupSettings,
    node_keys: Vec<Option<Zeroizing<[u8; 32]>>>,
    production: Option<Box<ProductionStartup>>,
}

impl HostStartup {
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

/// Loads TOML, genesis, and ordered wallets without writing files or opening
/// storage. Takes and clears the argument strings, including on error.
pub fn resolve_existing_node(
    args: &mut [String],
    default_data_dir: &str,
    hardware_threads: u32,
    version: StartupVersion,
) -> Result<Box<HostStartup>> {
    let args = Zeroizing::new(args.iter_mut().map(std::mem::take).collect::<Vec<_>>());
    let flags = StartArgs::parse(&args)?;
    let (settings, paths) =
        NodeSettings::load(&flags, Path::new(default_data_dir), hardware_threads)?;
    let genesis = Genesis::load(&paths.genesis)?;
    let wallets = Wallet::load_ordered(&paths.wallets, flags.keys)?;
    let identities: Vec<_> = wallets
        .iter()
        .map(|wallet| wallet.identity.clone())
        .collect();
    let selected = SelectedProductionConfig::select(
        &genesis,
        &settings,
        &paths,
        &version,
        identities.clone(),
    )?;
    let public = public_host_settings(
        settings,
        &paths,
        &genesis,
        selected.bootstrap().storage_genesis,
        identities,
    )?;
    let (node_keys, vrf_keys) = wallets
        .into_iter()
        .map(|wallet| (Some(wallet.node_secret), wallet.vrf_secret))
        .unzip();
    Ok(Box::new(HostStartup {
        public,
        node_keys,
        production: Some(Box::new(ProductionStartup {
            selected: Box::new(selected),
            concrete_path: paths.storage().join("state_db"),
            vrf_keys,
        })),
    }))
}

pub(crate) fn resolve_process_node(
    arguments: &mut [ProcessArgument<'_>],
    default_data_dir: &str,
    hardware_threads: u32,
    version: StartupVersion,
) -> Result<Box<HostStartup>> {
    let cleanup = ProcessSecrets(arguments);
    let mut args = Zeroizing::new(Vec::with_capacity(cleanup.0.len()));
    for argument in cleanup.0.iter() {
        let text = std::str::from_utf8(argument.bytes).context("daemon arguments must be UTF-8")?;
        args.push(text.to_owned());
    }
    resolve_existing_node(&mut args, default_data_dir, hardware_threads, version)
        .map_err(|error| anyhow::anyhow!("{error:#}"))
}

struct ProcessSecrets<'a, 'b>(&'a mut [ProcessArgument<'b>]);

impl Drop for ProcessSecrets<'_, '_> {
    fn drop(&mut self) {
        let mut secret_value = false;
        for argument in self.0.iter_mut() {
            let bytes = &mut *argument.bytes;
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

pub(crate) fn import_legacy_production_startup(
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

fn public_host_settings(
    node: NodeSettings,
    paths: &NodePaths,
    genesis: &Genesis,
    storage_genesis_hash: [u8; 32],
    wallets: Vec<crate::SigningIdentity>,
) -> Result<HostStartupSettings> {
    let network = node.network;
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
    let profiles = node
        .logging
        .configurations
        .into_iter()
        .filter(|profile| profile.on);
    let logging = profiles
        .map(|profile| {
            let verbosity = profile.verbosity;
            let channels = profile
                .channels
                .into_iter()
                .map(|channel| HostLogChannel {
                    name: channel.name,
                    verbosity: channel.verbosity.unwrap_or(verbosity) as i8,
                })
                .collect();
            let sinks = profile
                .outputs
                .into_iter()
                .map(|sink| match sink {
                    LogOutput::Console { format } => Ok(HostLogSink {
                        file: false,
                        format,
                        file_name: String::new(),
                        max_size: 0,
                        rotation_size: 0,
                        time_based_rotation: String::new(),
                    }),
                    LogOutput::File {
                        format,
                        file_name,
                        max_size,
                        rotation_size,
                        time_based_rotation,
                    } => Ok(HostLogSink {
                        file: true,
                        format,
                        file_name: path_string(&paths.logs.join(file_name))?,
                        max_size,
                        rotation_size,
                        time_based_rotation,
                    }),
                })
                .collect::<Result<_>>()?;
            Ok(HostLogProfile {
                name: profile.name,
                verbosity: verbosity as i8,
                channels,
                sinks,
            })
        })
        .collect::<Result<_>>()?;
    Ok(HostStartupSettings {
        data_path: path_string(&paths.data)?,
        storage_path: path_string(&paths.storage())?,
        log_path: path_string(&paths.logs)?,
        network: HostNetwork {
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
        },
        logging,
        final_chain_cache_in_blocks: node.final_chain_cache_in_blocks,
        propose_dag_gas_limit: node.propose_dag_gas_limit,
        propose_pbft_gas_limit: node.propose_pbft_gas_limit,
        transactions_pool_size: node
            .transactions_pool_size
            .try_into()
            .context("transactions_pool_size is too large")?,
        blocks_gas_pricer: node.blocks_gas_pricer,
        report_malicious_behaviour: node.report_malicious_behaviour,
        db_snapshot_each_n_pbft_block: node.db_config.db_snapshot_each_n_pbft_block,
        db_max_snapshots: node.db_config.db_max_snapshots,
        db_max_open_files: node.db_config.db_max_open_files,
        chain_id: genesis.chain_id,
        storage_genesis_hash,
        dag_gas_limit: genesis.dag_gas_limit,
        delegation_delay: genesis.dpos.delegation_delay,
        signed_dag_block: genesis.signed_dag_rlp(),
        wallets,
    })
}

fn path_string(path: &Path) -> Result<String> {
    path.to_str()
        .map(str::to_owned)
        .context("selected path must be UTF-8")
}

#[cfg(test)]
mod tests;
