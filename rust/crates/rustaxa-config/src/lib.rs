//! Validate node inputs and select immutable settings for Rust startup.
//! The C++ host receives public settings and separate private key input.

#[cfg(feature = "production_integration_test")]
use anyhow::{Result, ensure};

mod arguments;
mod genesis;
mod host_startup;
mod logging;
mod maintenance;
mod network;
mod node_profiles;
mod node_settings;
mod operator_files;
mod passwd_home;
mod services;
mod startup_snapshot;
mod toml_rows;
mod utility;
mod wallet;

#[cfg(feature = "production_integration_test")]
use host_startup::import_fixture_startup;
pub use host_startup::{HostStartup, ProductionStartup, resolve_existing_node};
use host_startup::{NodeCommand, run_process_command};

use logging::LoggingReload;

#[cfg(feature = "production_integration_test")]
pub use ffi::NativeSelectedProductionConfig;

pub use ffi::{
    ConsensusApplicationBootstrapConfig, DagProposerConfig, FinalChainRewardsConfig,
    GasPricerConfig, GenesisAccount, GenesisDelegation, GenesisDposConfig, GenesisValidator,
    PbftServiceConfig, RedelegationCorrection, RewardsFrequencyRule, SigningIdentity,
    SortitionRuntimeConfig, StartupVersion,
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

/// Consumes the native source and transfers its startup data to Rust.
///
/// A null source or a zero schema major version returns an error. On success,
/// the snapshot owns the same configuration and transaction policy as the source.
#[cfg(feature = "production_integration_test")]
pub fn bind_selected_production_config(
    source: cxx::UniquePtr<ffi::NativeSelectedProductionConfig>,
) -> Result<Box<SelectedProductionConfig>> {
    let config = source
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("PRODUCTION_SELECTED_CONFIG_SOURCE_UNAVAILABLE"))?;
    ensure!(
        config.native_bootstrap().schema_major != 0,
        "PRODUCTION_SELECTED_SCHEMA_MAJOR_ZERO"
    );
    let transaction_max_gas = config.native_transaction_max_gas();
    let transaction_min_gas_price = config.native_transaction_min_gas_price();
    Ok(Box::new(SelectedProductionConfig {
        bootstrap: ffi::take_native_bootstrap(source),
        transaction_max_gas,
        transaction_min_gas_price,
    }))
}

#[cxx::bridge(namespace = "rustaxa")]
mod ffi {
    /// Version and database schema of the daemon that opens the selected stores.
    struct StartupVersion {
        schema_major: u32,
        schema_minor: u32,
        major: u16,
        minor: u16,
        patch: u16,
        network: u16,
    }

    struct HostConnection {
        has_http: bool,
        http_port: u16,
        has_ws: bool,
        ws_port: u16,
        threads: u16,
    }

    struct HostMetrics {
        port: u16,
        polling_interval_ms: u16,
    }

    struct HostDdos {
        vote_accepting_periods: u64,
        vote_accepting_rounds: u64,
        vote_accepting_steps: u64,
        log_packets_stats: bool,
        packets_stats_time_period_ms: u32,
        peer_max_packets_processing_time_us: u32,
        peer_max_packets_queue_size_limit: u32,
        max_packets_queue_size: u32,
    }

    struct HostBootPeer {
        id: String,
        ip: String,
        port: u16,
    }

    struct HostNetwork {
        boot_nodes: Vec<HostBootPeer>,
        priority_nodes: Vec<String>,
        listen_ip: String,
        public_ip: String,
        listen_port: u16,
        transaction_interval_ms: u16,
        ideal_peer_count: u16,
        max_peer_count: u16,
        sync_level_size: u16,
        worker_threads: u16,
        packets_processing_threads: u16,
        peer_blacklist_timeout: u16,
        disable_peer_blacklist: bool,
        deep_syncing_threshold: u16,
        rpc: Vec<HostConnection>,
        graphql: Vec<HostConnection>,
        prometheus: Vec<HostMetrics>,
        ddos: HostDdos,
    }

    struct HostLogChannel {
        name: String,
        verbosity: i8,
    }

    struct HostLogSink {
        file: bool,
        format: String,
        file_name: String,
        max_size: u64,
        rotation_size: u64,
        time_based_rotation: String,
    }

    struct HostLogProfile {
        name: String,
        verbosity: i8,
        channels: Vec<HostLogChannel>,
        sinks: Vec<HostLogSink>,
    }

    /// Enabled profiles and their resolved file sink directory.
    struct HostLogging {
        log_path: String,
        profiles: Vec<HostLogProfile>,
    }

    /// App initializes active plugins in name order after bootstrap.
    struct HostPlugins {
        active: Vec<String>,
        test_rpc: bool,
        debug_rpc: bool,
        light_history: u64,
        state_db_pruning: bool,
        live_cleanup: bool,
    }

    /// Public settings for the remaining C++ host consumers.
    struct HostStartupSettings {
        plugins: HostPlugins,
        data_path: String,
        storage_path: String,
        network: HostNetwork,
        logging: HostLogging,
        transactions_pool_size: u32,
        chain_id: u64,
        storage_genesis_hash: [u8; 32],
        dag_gas_limit: u64,
        delegation_delay: u32,
        signed_dag_block: Vec<u8>,
        wallets: Vec<SigningIdentity>,
    }

    /// TOML values compared with the legacy JSON configuration in the offline fixture.
    #[cfg(feature = "production_integration_test")]
    struct FixtureNodeSettings {
        final_chain_cache_in_blocks: u32,
        propose_pbft_gas_limit: u64,
        db_snapshot_each_n_pbft_block: u32,
        db_max_snapshots: u32,
        db_max_open_files: u32,
    }

    /// The native caller borrows its wallet bytes for the import call only.
    #[cfg(feature = "production_integration_test")]
    struct BorrowedVrfKey<'a> {
        bytes: &'a [u8],
    }

    struct ProcessArgument<'a> {
        bytes: &'a mut [u8],
    }

    extern "Rust" {
        type HostStartup;
        type LoggingReload;
        fn take_logging_reload(self: &mut HostStartup) -> Result<Box<LoggingReload>>;
        fn changed_logging(self: &mut LoggingReload) -> Result<Vec<HostLogging>>;
        fn accept_logging(self: &mut LoggingReload);
        type ProductionStartup;
        fn run_process_command(
            args: &mut [ProcessArgument],
            version_json: &str,
            hardware_threads: u32,
            version: StartupVersion,
        ) -> Result<Box<NodeCommand>>;
        type NodeCommand;
        fn starts_node(self: &NodeCommand) -> bool;
        fn take_startup(self: &mut NodeCommand) -> Result<Box<HostStartup>>;
        #[cfg(feature = "production_integration_test")]
        fn fixture_node_settings(self: &HostStartup) -> &FixtureNodeSettings;
        fn host_settings(self: &HostStartup) -> &HostStartupSettings;
        fn take_node_key(self: &mut HostStartup, index: usize, output: &mut [u8]) -> Result<()>;
        fn take_production_startup(self: &mut HostStartup) -> Result<Box<ProductionStartup>>;
        #[cfg(feature = "production_integration_test")]
        fn import_fixture_startup(
            source: UniquePtr<NativeSelectedProductionConfig>,
            concrete_path: String,
            keys: &[BorrowedVrfKey],
        ) -> Result<Box<ProductionStartup>>;
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct GenesisAccount {
        address: [u8; 20],
        balance: Vec<u8>,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct GenesisDelegation {
        delegator: [u8; 20],
        stake: Vec<u8>,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct GenesisValidator {
        address: [u8; 20],
        owner: [u8; 20],
        vrf_key: [u8; 32],
        commission: u16,
        description: String,
        endpoint: String,
        total_stake: Vec<u8>,
        delegations: Vec<GenesisDelegation>,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct GenesisDposConfig {
        eligibility_balance_threshold: Vec<u8>,
        vote_eligibility_balance_step: Vec<u8>,
        validator_maximum_stake: Vec<u8>,
        minimum_deposit: Vec<u8>,
        commission_change_delta: u16,
        commission_change_frequency: u32,
        delegation_delay: u64,
        // Exclusive period boundary below which legacy DAG VDF sortition uses
        // the snapshot total eligible vote count as denominator.
        dag_vdf_sortition_total_vote_count_until_period: u64,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct RewardsFrequencyRule {
        from_period: u64,
        frequency: u32,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct RedelegationCorrection {
        validator: [u8; 20],
        delegator: [u8; 20],
        amount: Vec<u8>,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct FinalChainRewardsConfig {
        committee_size: u32,
        magnolia_period: u64,
        phalaenopsis_period: u64,
        aspen_part_one_period: u64,
        fix_claim_all_block_num: u64,
        fix_redelegate_block_num: u64,
        aspen_part_two_period: u64,
        max_block_author_reward_percent: u16,
        dag_proposers_reward_percent: u16,
        yield_percentage: u16,
        dpos_blocks_per_year: u32,
        dpos_delegation_locking_period: u64,
        cornus_period: u64,
        cornus_delegation_locking_period: u64,
        genesis_balance_sum: Vec<u8>,
        aspen_max_supply: Vec<u8>,
        aspen_generated_rewards: Vec<u8>,
        cacti_period: u64,
        cacti_delegation_locking_period: u64,
        magnolia_jail_time: u64,
        cacti_jail_time: u64,
        frequency_rules: Vec<RewardsFrequencyRule>,
        redelegations: Vec<RedelegationCorrection>,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct GasPricerConfig {
        percentile: u64,
        minimum_price: [u8; 32],
        history_blocks: usize,
        is_light_node: bool,
        blocks_gas_pricer: bool,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct SortitionRuntimeConfig {
        threshold_upper: u16,
        difficulty_min: u16,
        difficulty_max: u16,
        difficulty_stale: u16,
        lambda_bound: u16,
        changes_count_for_average: u16,
        dag_efficiency_target_low: u16,
        dag_efficiency_target_high: u16,
        changing_interval: u16,
        computation_interval: u16,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct PbftServiceConfig {
        genesis_lambda_ms: u64,
        cacti_lambda_max_ms: u64,
        cacti_lambda_default_ms: u64,
        cacti_block: u64,
        max_exponential_lambda_ms: u64,
        max_steps: u64,
        deadline_ms: u64,
        polling_interval_ms: u64,
        report_malicious_behaviour: bool,
        magnolia_activation_period: u64,
        ficus_activation_period: u64,
        pillar_blocks_interval: u64,
        sync_level_size: u64,
        deep_syncing_threshold: u64,
        is_light_node: bool,
        light_node_history: u64,
        committee_size: u64,
        number_of_proposers: u64,
        dag_blocks_size: u64,
        ghost_path_move_back: u64,
        node_version_major: u16,
        node_version_minor: u16,
        node_version_patch: u16,
        node_version_network: u16,
        node_version_suffix: Vec<u8>,
        default_pbft_gas_limit: u64,
        cornus_activation_period: u64,
        cornus_pbft_gas_limit: u64,
        lambda_min_ms: u64,
        lambda_change_interval: u64,
        lambda_change_ms: u64,
        consensus_delay_ms: u64,
        dpos_blocks_per_year: u64,
        recently_finalized_factor: u64,
        chain_id: u64,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct SigningIdentity {
        wallet_index: u64,
        address: [u8; 20],
        node_public_key: [u8; 64],
        vrf_public_key: [u8; 32],
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct DagProposerConfig {
        total_transaction_shards: u16,
        proposal_dag_gas_limit: u64,
        default_dag_gas_limit: u64,
        cornus_dag_gas_limit: u64,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct ConsensusApplicationBootstrapConfig {
        storage_path: String,
        schema_major: u32,
        schema_minor: u32,
        storage_genesis: [u8; 32],
        dag_genesis: [u8; 32],
        dag_expiry_limit: u32,
        max_levels_per_period: u64,
        sortition_config: SortitionRuntimeConfig,
        transaction_queue_capacity: usize,
        gas_pricer_config: GasPricerConfig,
        proposal_dag_gas_limit: u64,
        pbft_config: PbftServiceConfig,
        signing_identities: Vec<SigningIdentity>,
        dag_proposer: DagProposerConfig,
        final_chain_block_gas_limit: u64,
        final_chain_genesis_timestamp: u64,
        final_chain_state_api_committed_period: u64,
        final_chain_state_api_committed_root: [u8; 32],
        final_chain_bridge_contract_address: [u8; 20],
        final_chain_genesis_accounts: Vec<GenesisAccount>,
        final_chain_genesis_validators: Vec<GenesisValidator>,
        final_chain_genesis_dpos_config: GenesisDposConfig,
        final_chain_rewards_config: FinalChainRewardsConfig,
    }

    #[cfg(feature = "production_integration_test")]
    unsafe extern "C++" {
        include!("rustaxa/selected_production_config.hpp");
        type NativeSelectedProductionConfig;
        fn native_bootstrap(
            self: &NativeSelectedProductionConfig,
        ) -> &ConsensusApplicationBootstrapConfig;
        fn native_transaction_max_gas(self: &NativeSelectedProductionConfig) -> u64;
        fn native_transaction_min_gas_price(self: &NativeSelectedProductionConfig) -> u64;
        fn take_native_bootstrap(
            source: UniquePtr<NativeSelectedProductionConfig>,
        ) -> ConsensusApplicationBootstrapConfig;
    }
    #[cfg(feature = "production_integration_test")]
    extern "Rust" {
        type SelectedProductionConfig;
        fn bind_selected_production_config(
            source: UniquePtr<NativeSelectedProductionConfig>,
        ) -> Result<Box<SelectedProductionConfig>>;
    }
}

#[cfg(all(test, feature = "production_integration_test"))]
mod tests {
    #[test]
    fn absent_native_source_is_refused() {
        let result = super::bind_selected_production_config(cxx::UniquePtr::null());
        let error = result.err().expect("null source must fail");
        assert!(
            error
                .to_string()
                .contains("PRODUCTION_SELECTED_CONFIG_SOURCE_UNAVAILABLE")
        );
    }
}
