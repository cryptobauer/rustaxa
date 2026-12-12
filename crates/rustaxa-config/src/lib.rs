//! Resolve validator arguments, operator files, genesis and wallets.
//!
//! [`resolve_process_arguments`] can complete a utility or configuration command,
//! write operator files and apply requested maintenance. For node startup it
//! returns [`HostStartup`]. The host borrows public settings and takes the key
//! material and production inputs once. Execution checks the selected stores.

mod arguments;
mod genesis;
mod host_startup;
mod logging;
mod maintenance;
mod network;
mod node_settings;
mod operator_files;
mod passwd_home;
mod presets;
mod services;
mod startup_snapshot;
mod toml_rows;
mod utility;
mod wallet;

mod model;

pub use host_startup::{
    HostStartup, ProductionStartup, resolve_existing_node, resolve_process_arguments,
};
pub use logging::LoggingReload;
pub use node_settings::{LogFormat, LogLevel};

pub use model::{
    ConsensusApplicationBootstrapConfig, DagProposerConfig, FinalChainRewardsConfig,
    GasPricerConfig, GenesisAccount, GenesisDelegation, GenesisDposConfig, GenesisValidator,
    HostBootPeer, HostConnection, HostDdos, HostLogChannel, HostLogProfile, HostLogSink,
    HostLogging, HostMetrics, HostNetwork, HostPlugins, HostStartupSettings, PbftServiceConfig,
    RedelegationCorrection, RewardsFrequencyRule, SigningIdentity, SortitionRuntimeConfig,
    StartupVersion,
};

/// An owned snapshot of the configuration selected for the application.
///
/// The resolver validates the selected inputs. The execution owner qualifies
/// existing storage separately.
///
/// ```compile_fail
/// use rustaxa_config::{ConsensusApplicationBootstrapConfig, SelectedProductionConfig};
/// fn forge(bootstrap: ConsensusApplicationBootstrapConfig) -> SelectedProductionConfig {
///     SelectedProductionConfig { bootstrap, transaction_max_gas: 1, transaction_min_gas_price: 1 }
/// }
/// ```
pub struct SelectedProductionConfig {
    bootstrap: ConsensusApplicationBootstrapConfig,
    transaction_max_gas: u64,
    transaction_min_gas_price: u64,
}

impl SelectedProductionConfig {
    /// Borrows the settings for storage, consensus, and FinalChain startup.
    pub fn bootstrap(&self) -> &ConsensusApplicationBootstrapConfig {
        &self.bootstrap
    }
    /// Returns the configured maximum gas per admitted transaction.
    pub fn transaction_max_gas(&self) -> u64 {
        self.transaction_max_gas
    }
    /// Returns the configured minimum gas price per admitted transaction.
    pub fn transaction_min_gas_price(&self) -> u64 {
        self.transaction_min_gas_price
    }
}
