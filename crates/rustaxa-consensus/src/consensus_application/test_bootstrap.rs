//! Provides deterministic application configuration for consensus unit tests.

use super::*;
use crate::dag_service::DagServiceConfig;
use crate::gas_pricer::GasPricerConfig;
use crate::sortition::{SortitionConfig, SortitionParams, VdfParams, VrfParams};
use crate::transaction_service::TransactionServiceConfig;

/// Returns the deterministic native bootstrap shared by consensus unit tests.
///
/// The fixture uses one storage owner and the production bootstrap path. Callers
/// may vary validators and the DPoS delegation delay; all other consensus inputs
/// are fixed. This helper does not open storage or publish a partial application.
pub(crate) fn consensus_application_test_bootstrap(
    storage_path: PathBuf,
    genesis_validators: Vec<GenesisValidator>,
    delegation_delay: u64,
) -> ConsensusApplicationBootstrap {
    let mut consensus = deterministic_test_config();
    consensus
        .dag_transaction
        .transaction
        .gas_pricer_config
        .minimum_price = U256::zero();
    ConsensusApplicationBootstrap {
        storage_path,
        schema_major: 1,
        schema_minor: 0,
        storage_genesis_hash: H256::repeat_byte(1),
        final_chain: ConsensusFinalChainConfig {
            block_gas_limit: FinalChainGas::ZERO,
            genesis_timestamp: 0,
            state_api_committed_period: 0,
            state_api_committed_root: H256::repeat_byte(3),
            bridge_contract_address: [0; 20],
            genesis_accounts: Vec::new(),
            genesis_validators,
            genesis_dpos: GenesisDposConfig {
                eligibility_balance_threshold: U256::from(1_000).into(),
                vote_eligibility_balance_step: U256::from(1_000).into(),
                validator_maximum_stake: U256::from(30_000).into(),
                delegation_delay,
                ..GenesisDposConfig::default()
            },
            rewards: FinalChainRewardsConfig {
                aspen_part_one_period: u64::MAX.into(),
                ..FinalChainRewardsConfig::default()
            },
        },
        consensus,
    }
}

pub(super) fn deterministic_test_config() -> ConsensusApplicationConfig {
    ConsensusApplicationConfig {
        maximum_transaction_gas: 1_000_000,
        signing_identities: Vec::new(),
        polling_interval_ms: 100,
        dag_proposer: DagProposerConfig {
            total_transaction_shards: 1,
            proposal_dag_gas_limit: 1_000_000,
            default_dag_gas_limit: 1_000_000,
            default_pbft_gas_limit: 1_000_000,
            cornus_activation_period: u64::MAX,
            cornus_dag_gas_limit: 1_000_000,
            cornus_pbft_gas_limit: 1_000_000,
        },
        dag_transaction: DagTransactionServiceConfig {
            transaction: TransactionServiceConfig {
                queue_max_size: 16,
                gas_pricer_config: GasPricerConfig {
                    percentile: 50,
                    minimum_price: U256::one(),
                    history_blocks: 0,
                    is_light_node: false,
                    blocks_gas_pricer: false,
                },
                proposal_dag_gas_limit: 1_000_000,
            },
            dag: DagServiceConfig {
                genesis_hash: H256::repeat_byte(1),
                dag_expiry_limit: 32,
                max_levels_per_period: 100,
            },
            sortition: SortitionConfig {
                params: SortitionParams {
                    vrf: VrfParams {
                        threshold_upper: 0x100,
                    },
                    vdf: VdfParams {
                        difficulty_min: 1,
                        difficulty_max: 10,
                        difficulty_stale: 5,
                        lambda_bound: 100,
                    },
                },
                changes_count_for_average: 8,
                dag_efficiency_targets: (5_000, 10_000),
                changing_interval: 10,
                computation_interval: 5,
            },
        },
        pbft: PbftServiceConfig {
            genesis_lambda_ms: 100,
            cacti_lambda_max_ms: 1_500,
            cacti_lambda_default_ms: 500,
            cacti_block: 1,
            max_exponential_lambda_ms: 60_000,
            max_steps: 13,
            deadline_ms: 1_000,
            block_propagation_ms: None,
            polling_interval_ms: 100,
            report_malicious_behaviour: true,
            magnolia_activation_period: 0,
            ficus_activation_period: 0,
            pillar_blocks_interval: 10,
            sync_level_size: 10,
            deep_syncing_threshold: 5,
            is_light_node: false,
            light_node_history: 0,
            network_identity: crate::network_api::NetworkNodeIdentity::default(),
            committee_size: 1,
            number_of_proposers: 1,
            dag_blocks_size: 50,
            ghost_path_move_back: 0,
            node_version: (0, 0, 0, 0),
            node_version_suffix: b"T".to_vec(),
            default_pbft_gas_limit: 1_000_000,
            cornus_activation_period: u64::MAX,
            cornus_pbft_gas_limit: 1_000_000,
            process_synced_policy: crate::pbft_service::PbftProcessSyncedPolicy {
                chain_id: 2999,
                lambda_min_ms: 100,
                lambda_change_interval: 10,
                lambda_change_ms: 10,
                consensus_delay_ms: 400,
                dpos_blocks_per_year: 500,
                recently_finalized_factor: 3,
            },
        },
    }
}
