//! Project selected public inputs into the immutable production snapshot.

use crate::genesis::Genesis;
use crate::node_settings::{NodePaths, NodeSettings};
use crate::{
    ConsensusApplicationBootstrapConfig, DagProposerConfig, FinalChainRewardsConfig,
    GasPricerConfig, GenesisAccount, GenesisDelegation, GenesisDposConfig, GenesisValidator,
    PbftServiceConfig, RedelegationCorrection, RewardsFrequencyRule, SelectedProductionConfig,
    SigningIdentity, SortitionRuntimeConfig, model::StartupVersion,
};
use anyhow::{Context, Result, ensure};
use ethereum_types::U256;

impl SelectedProductionConfig {
    pub(super) fn select(
        genesis: &Genesis,
        node: &NodeSettings,
        paths: &NodePaths,
        version: &StartupVersion,
        identities: Vec<SigningIdentity>,
    ) -> Result<Self> {
        ensure!(
            version.schema_major != 0,
            "PRODUCTION_SELECTED_SCHEMA_MAJOR_ZERO"
        );
        ensure!(
            node.network.ddos_protection.vote_accepting_periods
                <= u64::from(genesis.dpos.delegation_delay),
            "network.ddos_protection.vote_accepting_periods exceeds dpos.delegation_delay"
        );
        let bootstrap = ConsensusApplicationBootstrapConfig {
            storage_path: paths
                .storage()
                .into_os_string()
                .into_string()
                .ok()
                .context("storage path must be UTF-8")?,
            schema_major: version.schema_major,
            schema_minor: version.schema_minor,
            storage_genesis: genesis.storage_hash().0,
            dag_genesis: genesis.dag_hash().0,
            dag_expiry_limit: 1000,
            max_levels_per_period: 100,
            sortition_config: sortition(genesis),
            transaction_queue_capacity: node.transactions_pool_size,
            gas_pricer_config: GasPricerConfig {
                percentile: genesis.gas_price[0],
                minimum_price: U256::from(genesis.forks.transaction_min_gas_price).to_big_endian(),
                history_blocks: genesis.gas_price[1]
                    .try_into()
                    .context("gas_price.blocks is too large")?,
                is_light_node: false,
                blocks_gas_pricer: node.blocks_gas_pricer,
            },
            proposal_dag_gas_limit: node.propose_dag_gas_limit,
            pbft_config: pbft(genesis, node, version),
            signing_identities: identities,
            dag_proposer: DagProposerConfig {
                total_transaction_shards: genesis.dag_shard.max(1),
                proposal_dag_gas_limit: node.propose_dag_gas_limit,
                default_dag_gas_limit: genesis.dag_gas_limit,
                cornus_dag_gas_limit: genesis.forks.cornus_dag_gas_limit,
            },
            final_chain_block_gas_limit: genesis.pbft.gas_limit,
            final_chain_genesis_timestamp: genesis.dag_block.timestamp,
            final_chain_state_api_committed_period: 0,
            final_chain_state_api_committed_root: [0; 32],
            final_chain_bridge_contract_address: genesis.forks.bridge_address,
            final_chain_genesis_accounts: accounts(genesis)?,
            final_chain_genesis_validators: validators(genesis),
            final_chain_genesis_dpos_config: dpos_config(genesis),
            final_chain_rewards_config: rewards(genesis),
        };
        Ok(Self {
            bootstrap,
            transaction_max_gas: genesis.forks.transaction_max_gas,
            transaction_min_gas_price: genesis.forks.transaction_min_gas_price,
        })
    }
}

fn sortition(genesis: &Genesis) -> SortitionRuntimeConfig {
    let config = &genesis.sortition;
    SortitionRuntimeConfig {
        threshold_upper: config.threshold_upper,
        difficulty_min: config.difficulty_min,
        difficulty_max: config.difficulty_max,
        difficulty_stale: config.difficulty_stale,
        lambda_bound: config.lambda_bound,
        changes_count_for_average: config.changes_count_for_average,
        dag_efficiency_target_low: config.targets[0],
        dag_efficiency_target_high: config.targets[1],
        changing_interval: config.changing_interval,
        computation_interval: config.computation_interval,
    }
}

fn pbft(genesis: &Genesis, node: &NodeSettings, version: &StartupVersion) -> PbftServiceConfig {
    let pbft = &genesis.pbft;
    let forks = &genesis.forks;
    let cacti = &forks.cacti;
    PbftServiceConfig {
        genesis_lambda_ms: pbft.lambda_ms.into(),
        cacti_lambda_max_ms: cacti.lambda_max,
        cacti_lambda_default_ms: cacti.lambda_default,
        cacti_block: cacti.activation,
        max_exponential_lambda_ms: 60_000,
        max_steps: 13,
        deadline_ms: 4 * u64::from(pbft.lambda_ms),
        block_propagation_min_ms: cacti.block_propagation_min_ms,
        block_propagation_max_ms: cacti.block_propagation_max_ms,
        polling_interval_ms: 100,
        report_malicious_behaviour: node.report_malicious_behaviour,
        magnolia_activation_period: forks.magnolia,
        ficus_activation_period: forks.ficus,
        pillar_blocks_interval: forks.pillar_interval,
        sync_level_size: node.network.sync_level_size.into(),
        deep_syncing_threshold: node.network.deep_syncing_threshold.into(),
        is_light_node: false,
        light_node_history: 0,
        committee_size: pbft.committee_size.into(),
        number_of_proposers: pbft.number_of_proposers.into(),
        dag_blocks_size: pbft.dag_blocks_size.into(),
        ghost_path_move_back: pbft.ghost_path_move_back.into(),
        node_version_major: version.major,
        node_version_minor: version.minor,
        node_version_patch: version.patch,
        node_version_network: version.network,
        node_version_suffix: vec![b'T'],
        default_pbft_gas_limit: pbft.gas_limit,
        cornus_activation_period: forks.cornus,
        cornus_pbft_gas_limit: forks.cornus_pbft_gas_limit,
        lambda_min_ms: cacti.lambda_min,
        lambda_change_interval: cacti.lambda_change_interval,
        lambda_change_ms: cacti.lambda_change,
        consensus_delay_ms: cacti.consensus_delay,
        dpos_blocks_per_year: genesis.dpos.blocks_per_year.into(),
        recently_finalized_factor: 2,
        chain_id: genesis.chain_id,
    }
}

fn accounts(genesis: &Genesis) -> Result<Vec<GenesisAccount>> {
    let mut balances = genesis.initial_balances.clone();
    for validator in &genesis.dpos.validators {
        for (&delegator, &stake) in &validator.delegations {
            let balance = balances.entry(delegator).or_default();
            *balance = balance.checked_sub(stake).with_context(|| {
                format!("genesis delegation exceeds the balance of {delegator:#x}")
            })?;
        }
    }
    Ok(balances
        .into_iter()
        .map(|(address, balance)| GenesisAccount {
            address: address.0,
            balance: balance.to_big_endian().to_vec(),
        })
        .collect())
}

fn validators(genesis: &Genesis) -> Vec<GenesisValidator> {
    genesis
        .dpos
        .validators
        .iter()
        .map(|validator| {
            let total = validator
                .delegations
                .values()
                .fold(U256::zero(), |total, &stake| total.overflowing_add(stake).0);
            GenesisValidator {
                address: validator.address.0,
                owner: validator.owner.0,
                vrf_key: validator.vrf_key.0,
                commission: validator.commission,
                description: validator.description.clone(),
                endpoint: validator.endpoint.clone(),
                total_stake: total.to_big_endian().to_vec(),
                delegations: validator
                    .delegations
                    .iter()
                    .map(|(&delegator, &stake)| GenesisDelegation {
                        delegator: delegator.0,
                        stake: stake.to_big_endian().to_vec(),
                    })
                    .collect(),
            }
        })
        .collect()
}

fn dpos_config(genesis: &Genesis) -> GenesisDposConfig {
    let dpos = &genesis.dpos;
    GenesisDposConfig {
        eligibility_balance_threshold: dpos.eligibility_balance_threshold.to_big_endian().to_vec(),
        vote_eligibility_balance_step: dpos.vote_eligibility_balance_step.to_big_endian().to_vec(),
        validator_maximum_stake: dpos.validator_maximum_stake.to_big_endian().to_vec(),
        minimum_deposit: dpos.minimum_deposit.to_big_endian().to_vec(),
        commission_change_delta: dpos.commission_change_delta,
        commission_change_frequency: dpos.commission_change_frequency,
        delegation_delay: dpos.delegation_delay.into(),
        dag_vdf_sortition_total_vote_count_until_period: genesis.forks.magnolia,
    }
}

fn rewards(genesis: &Genesis) -> FinalChainRewardsConfig {
    let forks = &genesis.forks;
    let dpos = &genesis.dpos;
    let sum = genesis
        .initial_balances
        .values()
        .fold(U256::zero(), |total, &balance| {
            total.overflowing_add(balance).0
        });
    FinalChainRewardsConfig {
        committee_size: genesis.pbft.committee_size,
        magnolia_period: forks.magnolia,
        phalaenopsis_period: forks.phalaenopsis,
        aspen_part_one_period: forks.aspen_one,
        fix_claim_all_block_num: forks.fix_claim_all,
        fix_redelegate_block_num: forks.fix_redelegate,
        aspen_part_two_period: forks.aspen_two,
        max_block_author_reward_percent: dpos.max_block_author_reward,
        dag_proposers_reward_percent: dpos.dag_proposers_reward,
        yield_percentage: dpos.yield_percentage,
        dpos_blocks_per_year: dpos.blocks_per_year,
        dpos_delegation_locking_period: dpos.delegation_locking_period.into(),
        cornus_period: forks.cornus,
        cornus_delegation_locking_period: forks.cornus_delegation_locking_period,
        genesis_balance_sum: sum.to_big_endian().to_vec(),
        aspen_max_supply: forks.max_supply.to_big_endian().to_vec(),
        aspen_generated_rewards: forks.generated_rewards.to_big_endian().to_vec(),
        cacti_period: forks.cacti.activation,
        cacti_delegation_locking_period: forks.cacti.delegation_locking_period,
        magnolia_jail_time: forks.magnolia_jail_time,
        cacti_jail_time: forks.cacti.jail_time.into(),
        frequency_rules: forks
            .frequencies
            .iter()
            .map(|(&from_period, &frequency)| RewardsFrequencyRule {
                from_period,
                frequency,
            })
            .collect(),
        redelegations: forks
            .redelegations
            .iter()
            .map(|entry| RedelegationCorrection {
                validator: entry.validator,
                delegator: entry.delegator,
                amount: entry.amount.to_big_endian().to_vec(),
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests;
