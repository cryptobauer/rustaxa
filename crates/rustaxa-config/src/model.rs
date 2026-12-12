//! Node settings shared by configuration and validator startup.

use crate::node_settings::{LogFormat, LogLevel};

/// Version and database schema of the daemon that opens the selected stores.
pub struct StartupVersion {
    pub schema_major: u32,
    pub schema_minor: u32,
    pub major: u16,
    pub minor: u16,
    pub patch: u16,
    pub network: u16,
}

/// Optional HTTP and WebSocket ports and thread count for a public service.
pub struct HostConnection {
    pub has_http: bool,
    pub http_port: u16,
    pub has_ws: bool,
    pub ws_port: u16,
    pub threads: u16,
}

/// Selected metrics listener port and polling interval.
pub struct HostMetrics {
    pub port: u16,
    pub polling_interval_ms: u16,
}

/// Selected peer packet limits and statistics intervals.
pub struct HostDdos {
    pub vote_accepting_periods: u64,
    pub vote_accepting_rounds: u64,
    pub vote_accepting_steps: u64,
    pub log_packets_stats: bool,
    pub packets_stats_time_period_ms: u32,
    pub peer_max_packets_processing_time_us: u32,
    pub peer_max_packets_queue_size_limit: u32,
    pub max_packets_queue_size: u32,
}

/// Public identity and address of a configured boot peer.
pub struct HostBootPeer {
    pub id: String,
    pub ip: String,
    pub port: u16,
}

/// Selected peer network and listener settings.
pub struct HostNetwork {
    pub boot_nodes: Vec<HostBootPeer>,
    pub priority_nodes: Vec<String>,
    pub listen_ip: String,
    pub public_ip: String,
    pub listen_port: u16,
    pub transaction_interval_ms: u16,
    pub ideal_peer_count: u16,
    pub max_peer_count: u16,
    pub sync_level_size: u16,
    pub worker_threads: u16,
    pub packets_processing_threads: u16,
    pub peer_blacklist_timeout: u16,
    pub disable_peer_blacklist: bool,
    pub deep_syncing_threshold: u16,
    pub rpc: Vec<HostConnection>,
    pub graphql: Vec<HostConnection>,
    pub prometheus: Vec<HostMetrics>,
    pub dashboard_port: Option<u16>,
    pub ddos: HostDdos,
}

/// Target name and effective verbosity within a logging profile.
#[derive(Clone)]
pub struct HostLogChannel {
    pub name: String,
    pub verbosity: LogLevel,
}

/// Console or file sink settings. File sinks include the resolved file name.
pub struct HostLogSink {
    pub file: bool,
    pub format: LogFormat,
    pub file_name: String,
    pub max_size: u64,
    pub rotation_size: u64,
    pub time_based_rotation: String,
}

/// Enabled logging profile with its filters and sinks.
pub struct HostLogProfile {
    pub name: String,
    pub verbosity: LogLevel,
    pub channels: Vec<HostLogChannel>,
    pub sinks: Vec<HostLogSink>,
}

/// Enabled profiles and their resolved file sink directory.
pub struct HostLogging {
    pub log_path: String,
    pub profiles: Vec<HostLogProfile>,
}

/// Selected plugin names and options. The host controls service startup order.
pub struct HostPlugins {
    pub active: Vec<String>,
    pub test_rpc: bool,
    pub debug_rpc: bool,
    pub light_history: u64,
    pub state_db_pruning: bool,
    pub live_cleanup: bool,
}

/// Public settings for the node host.
pub struct HostStartupSettings {
    pub plugins: HostPlugins,
    pub data_path: String,
    pub storage_path: String,
    pub network: HostNetwork,
    pub logging: HostLogging,
    pub transactions_pool_size: u32,
    pub chain_id: u64,
    pub storage_genesis_hash: [u8; 32],
    pub dag_gas_limit: u64,
    pub delegation_delay: u32,
    pub signed_dag_block: Vec<u8>,
    pub wallets: Vec<SigningIdentity>,
}

/// Genesis account address and big-endian balance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GenesisAccount {
    pub address: [u8; 20],
    pub balance: Vec<u8>,
}

/// Genesis delegator address and big-endian stake.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GenesisDelegation {
    pub delegator: [u8; 20],
    pub stake: Vec<u8>,
}

/// Genesis validator identity, metadata, and initial stake.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GenesisValidator {
    pub address: [u8; 20],
    pub owner: [u8; 20],
    pub vrf_key: [u8; 32],
    pub commission: u16,
    pub description: String,
    pub endpoint: String,
    pub total_stake: Vec<u8>,
    pub delegations: Vec<GenesisDelegation>,
}

/// Genesis delegation, validator and voting settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GenesisDposConfig {
    pub eligibility_balance_threshold: Vec<u8>,
    pub vote_eligibility_balance_step: Vec<u8>,
    pub validator_maximum_stake: Vec<u8>,
    pub minimum_deposit: Vec<u8>,
    pub commission_change_delta: u16,
    pub commission_change_frequency: u32,
    pub delegation_delay: u64,
    // Exclusive period boundary below which legacy DAG VDF sortition uses
    // the snapshot total eligible vote count as denominator.
    pub dag_vdf_sortition_total_vote_count_until_period: u64,
}

/// First period and interval of a reward distribution schedule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RewardsFrequencyRule {
    pub from_period: u64,
    pub frequency: u32,
}

/// Validator, delegator and stake of a configured correction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RedelegationCorrection {
    pub validator: [u8; 20],
    pub delegator: [u8; 20],
    pub amount: Vec<u8>,
}

/// FinalChain rewards and fork activation settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FinalChainRewardsConfig {
    pub committee_size: u32,
    pub magnolia_period: u64,
    pub phalaenopsis_period: u64,
    pub aspen_part_one_period: u64,
    pub fix_claim_all_block_num: u64,
    pub fix_redelegate_block_num: u64,
    pub aspen_part_two_period: u64,
    pub max_block_author_reward_percent: u16,
    pub dag_proposers_reward_percent: u16,
    pub yield_percentage: u16,
    pub dpos_blocks_per_year: u32,
    pub dpos_delegation_locking_period: u64,
    pub cornus_period: u64,
    pub cornus_delegation_locking_period: u64,
    pub genesis_balance_sum: Vec<u8>,
    pub aspen_max_supply: Vec<u8>,
    pub aspen_generated_rewards: Vec<u8>,
    pub cacti_period: u64,
    pub cacti_delegation_locking_period: u64,
    pub magnolia_jail_time: u64,
    pub cacti_jail_time: u64,
    pub frequency_rules: Vec<RewardsFrequencyRule>,
    pub redelegations: Vec<RedelegationCorrection>,
}

/// Initial gas price floor and price history settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GasPricerConfig {
    pub percentile: u64,
    pub minimum_price: [u8; 32],
    pub history_blocks: usize,
    pub is_light_node: bool,
    pub blocks_gas_pricer: bool,
}

/// DAG VDF sortition parameters at startup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SortitionRuntimeConfig {
    pub threshold_upper: u16,
    pub difficulty_min: u16,
    pub difficulty_max: u16,
    pub difficulty_stale: u16,
    pub lambda_bound: u16,
    pub changes_count_for_average: u16,
    pub dag_efficiency_target_low: u16,
    pub dag_efficiency_target_high: u16,
    pub changing_interval: u16,
    pub computation_interval: u16,
}

/// Selected PBFT timing, fork, chain, and node version settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PbftServiceConfig {
    pub genesis_lambda_ms: u64,
    pub cacti_lambda_max_ms: u64,
    pub cacti_lambda_default_ms: u64,
    pub cacti_block: u64,
    pub max_exponential_lambda_ms: u64,
    pub max_steps: u64,
    pub deadline_ms: u64,
    pub block_propagation_min_ms: u32,
    pub block_propagation_max_ms: u32,
    pub polling_interval_ms: u64,
    pub report_malicious_behaviour: bool,
    pub magnolia_activation_period: u64,
    pub ficus_activation_period: u64,
    pub pillar_blocks_interval: u64,
    pub sync_level_size: u64,
    pub deep_syncing_threshold: u64,
    pub is_light_node: bool,
    pub light_node_history: u64,
    pub committee_size: u64,
    pub number_of_proposers: u64,
    pub dag_blocks_size: u64,
    pub ghost_path_move_back: u64,
    pub node_version_major: u16,
    pub node_version_minor: u16,
    pub node_version_patch: u16,
    pub node_version_network: u16,
    pub node_version_suffix: Vec<u8>,
    pub default_pbft_gas_limit: u64,
    pub cornus_activation_period: u64,
    pub cornus_pbft_gas_limit: u64,
    pub lambda_min_ms: u64,
    pub lambda_change_interval: u64,
    pub lambda_change_ms: u64,
    pub consensus_delay_ms: u64,
    pub dpos_blocks_per_year: u64,
    pub recently_finalized_factor: u64,
    pub chain_id: u64,
}

/// Public identity of a wallet at its selected index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SigningIdentity {
    pub wallet_index: u64,
    pub address: [u8; 20],
    pub node_public_key: [u8; 64],
    pub vrf_public_key: [u8; 32],
}

/// Transaction sharding and gas limits for the DAG proposer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DagProposerConfig {
    pub total_transaction_shards: u16,
    pub proposal_dag_gas_limit: u64,
    pub default_dag_gas_limit: u64,
    pub cornus_dag_gas_limit: u64,
}

/// Selected immutable inputs for storage, consensus, and FinalChain startup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsensusApplicationBootstrapConfig {
    pub storage_path: String,
    pub schema_major: u32,
    pub schema_minor: u32,
    pub storage_genesis: [u8; 32],
    pub dag_genesis: [u8; 32],
    pub dag_expiry_limit: u32,
    pub max_levels_per_period: u64,
    pub sortition_config: SortitionRuntimeConfig,
    pub transaction_queue_capacity: usize,
    pub gas_pricer_config: GasPricerConfig,
    pub proposal_dag_gas_limit: u64,
    pub pbft_config: PbftServiceConfig,
    pub signing_identities: Vec<SigningIdentity>,
    pub dag_proposer: DagProposerConfig,
    pub final_chain_block_gas_limit: u64,
    pub final_chain_genesis_timestamp: u64,
    pub final_chain_state_api_committed_period: u64,
    pub final_chain_state_api_committed_root: [u8; 32],
    pub final_chain_bridge_contract_address: [u8; 20],
    pub final_chain_genesis_accounts: Vec<GenesisAccount>,
    pub final_chain_genesis_validators: Vec<GenesisValidator>,
    pub final_chain_genesis_dpos_config: GenesisDposConfig,
    pub final_chain_rewards_config: FinalChainRewardsConfig,
}
