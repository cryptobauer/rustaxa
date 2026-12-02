//! Immutable constructor configuration. This record does not grant execution authority.
use crate::{
    consensus_application::{ConsensusApplicationConfig, DagProposerConfig},
    dag_service::DagServiceConfig,
    dag_transaction_service::DagTransactionServiceConfig,
    final_chain::FinalChain,
    network_api::NetworkNodeIdentity,
    pbft_service::{PbftProcessSyncedPolicy, PbftServiceConfig},
};
use ethereum_types::H256;
use rlp::RlpStream;
use rustaxa_storage::Storage;
use rustaxa_types::{
    Account, DposTokenAmount, FinalChainBlockNumber, FinalChainGas, FinalChainRewardsConfig,
    GenesisDposConfig, GenesisValidator, GenesisValidatorMetadata, RedelegationCorrection,
    evm_correction::CorrectionStage,
};
use std::collections::HashMap;
use tiny_keccak::{Hasher, Keccak};

/// A local configuration capture failure, never a candidate rejection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfigurationUnavailable {
    Conflict(&'static str),
    MissingGenesis,
    StorageRead(String),
}
impl std::fmt::Display for ConfigurationUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for ConfigurationUnavailable {}

/// Read-only configuration captured from the actual application constructor.
/// This identity does not prove network approval, enrollment or native state.
///
/// ```compile_fail
/// use rustaxa_consensus::ExecutionConfiguration;
/// let configuration = ExecutionConfiguration { canonical: Vec::new(), digest: [0; 32] };
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecutionConfiguration {
    canonical: Vec<u8>,
    digest: [u8; 32],
    full_genesis: H256,
}
impl ExecutionConfiguration {
    /// Borrows the complete canonical RLP record captured at construction.
    /// The caller cannot change the record through this view.
    pub fn canonical_bytes(&self) -> &[u8] {
        &self.canonical
    }
    /// Returns Keccak-256 of the complete canonical record. The value identifies
    /// constructor inputs; it does not prove network or state approval.
    pub fn digest(&self) -> [u8; 32] {
        self.digest
    }
    pub(crate) fn full_genesis(&self) -> H256 {
        self.full_genesis
    }
    pub(crate) fn capture(
        storage: &Storage,
        expected_genesis: H256,
        chain: &FinalChain,
        config: &ConsensusApplicationConfig,
        bridge: [u8; 20],
    ) -> Result<Self, ConfigurationUnavailable> {
        let stored = storage
            .metadata()
            .genesis_hash()
            .map_err(|e| ConfigurationUnavailable::StorageRead(e.to_string()))?
            .ok_or(ConfigurationUnavailable::MissingGenesis)?;
        if stored.as_slice() != expected_genesis.as_bytes() {
            return Err(ConfigurationUnavailable::Conflict("full_genesis"));
        }
        Self::prepare(
            expected_genesis,
            &chain.native_execution_configuration(),
            config,
            bridge,
        )
    }

    /// Prepares constructor identity without storage access or execution authority.
    pub(crate) fn prepare(
        genesis: H256,
        native: &NativeExecutionConfiguration,
        config: &ConsensusApplicationConfig,
        bridge: [u8; 20],
    ) -> Result<Self, ConfigurationUnavailable> {
        Self::compose(genesis, native, config, bridge)
    }

    fn compose(
        genesis: H256,
        native: &NativeExecutionConfiguration,
        config: &ConsensusApplicationConfig,
        bridge: [u8; 20],
    ) -> Result<Self, ConfigurationUnavailable> {
        let ConsensusApplicationConfig {
            maximum_transaction_gas: _,
            dag_transaction,
            pbft,
            signing_identities: _,
            polling_interval_ms: _,
            dag_proposer,
        } = config;
        let DagTransactionServiceConfig {
            transaction: _,
            dag,
            sortition: _,
        } = dag_transaction;
        let DagServiceConfig {
            genesis_hash: dag_genesis,
            dag_expiry_limit: _,
            max_levels_per_period,
        } = dag;
        let PbftServiceConfig {
            genesis_lambda_ms,
            cacti_lambda_max_ms,
            cacti_lambda_default_ms,
            cacti_block,
            max_exponential_lambda_ms: _,
            max_steps: _,
            deadline_ms: _,
            block_propagation_ms: _,
            polling_interval_ms: _,
            report_malicious_behaviour: _,
            magnolia_activation_period,
            ficus_activation_period,
            pillar_blocks_interval,
            sync_level_size: _,
            deep_syncing_threshold: _,
            is_light_node: _,
            light_node_history: _,
            network_identity,
            committee_size,
            number_of_proposers: _,
            dag_blocks_size: _,
            ghost_path_move_back: _,
            node_version: _,
            node_version_suffix: _,
            default_pbft_gas_limit,
            cornus_activation_period,
            cornus_pbft_gas_limit,
            process_synced_policy,
        } = pbft;
        let NetworkNodeIdentity {
            chain_id,
            genesis_hash,
            node_major_version: _,
            node_minor_version: _,
            node_patch_version: _,
            is_light_node: _,
            light_node_history: _,
        } = network_identity;
        let PbftProcessSyncedPolicy {
            chain_id: synced_chain_id,
            lambda_min_ms,
            lambda_change_interval,
            lambda_change_ms,
            consensus_delay_ms,
            dpos_blocks_per_year,
            recently_finalized_factor: _,
        } = process_synced_policy;
        let DagProposerConfig {
            total_transaction_shards: _,
            proposal_dag_gas_limit: _,
            default_dag_gas_limit: _,
            default_pbft_gas_limit: proposer_default,
            cornus_activation_period: proposer_cornus,
            cornus_dag_gas_limit: _,
            cornus_pbft_gas_limit: proposer_cornus_gas,
        } = dag_proposer;
        let rewards = native.rewards();
        let checks = [
            (chain_id == synced_chain_id, "chain_id"),
            (
                genesis_hash.as_slice() == genesis.as_bytes(),
                "full_genesis",
            ),
            (
                *magnolia_activation_period == rewards.magnolia_period.as_u64(),
                "magnolia_period",
            ),
            (
                *cacti_block == rewards.cacti_period.as_u64(),
                "cacti_period",
            ),
            (
                *cornus_activation_period == rewards.cornus_period.as_u64(),
                "cornus_period",
            ),
            (
                u32::try_from(*committee_size).ok() == Some(rewards.committee_size),
                "committee_size",
            ),
            (
                *dpos_blocks_per_year == rewards.dpos_blocks_per_year,
                "dpos_blocks_per_year",
            ),
            (
                proposer_default == default_pbft_gas_limit,
                "proposer_default_pbft_gas_limit",
            ),
            (
                proposer_cornus == cornus_activation_period,
                "proposer_cornus_period",
            ),
            (
                proposer_cornus_gas == cornus_pbft_gas_limit,
                "proposer_cornus_pbft_gas_limit",
            ),
            (
                *ficus_activation_period == native.ficus_period().as_u64(),
                "ficus_period",
            ),
        ];
        for (valid, field) in checks {
            if !valid {
                return Err(ConfigurationUnavailable::Conflict(field));
            }
        }
        let mut root = RlpStream::new_list(10);
        raw(&mut root, b"rustaxa-execution-configuration");
        raw(&mut root, &1u16.to_be_bytes());
        raw(&mut root, &chain_id.to_be_bytes());
        raw(&mut root, genesis.as_bytes());
        raw(&mut root, dag_genesis.as_bytes());
        raw(&mut root, &max_levels_per_period.to_be_bytes());
        root.append_raw(native.canonical_bytes(), 1);
        root.begin_list(3);
        raw(&mut root, &bridge);
        raw(&mut root, &pillar_blocks_interval.to_be_bytes());
        raw(&mut root, &10_000_000u64.to_be_bytes());
        root.begin_list(9);
        raw(&mut root, &genesis_lambda_ms.to_be_bytes());
        raw(&mut root, &cacti_block.to_be_bytes());
        for value in [
            lambda_min_ms,
            cacti_lambda_max_ms,
            cacti_lambda_default_ms,
            lambda_change_interval,
            lambda_change_ms,
            consensus_delay_ms,
            dpos_blocks_per_year,
        ] {
            raw(&mut root, &value.to_be_bytes());
        }
        root.begin_list(3);
        for value in [
            default_pbft_gas_limit,
            cornus_activation_period,
            cornus_pbft_gas_limit,
        ] {
            raw(&mut root, &value.to_be_bytes());
        }
        let canonical = root.out().to_vec();
        let mut digest = [0; 32];
        let mut hasher = Keccak::v256();
        hasher.update(&canonical);
        hasher.finalize(&mut digest);
        Ok(Self {
            canonical,
            digest,
            full_genesis: genesis,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NativeConfigurationInput {
    block_gas_limit: FinalChainGas,
    genesis_timestamp: u64,
    genesis_root: H256,
    enforce: bool,
    ficus: FinalChainBlockNumber,
    accounts: Vec<([u8; 20], Vec<u8>)>,
    validators: Vec<GenesisValidator>,
    dpos: GenesisDposConfig,
    original_sum: Option<DposTokenAmount>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NativeConfigurationSeed {
    input: NativeConfigurationInput,
    rewards: FinalChainRewardsConfig,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NativeExecutionConfiguration {
    canonical: Vec<u8>,
    seed: NativeConfigurationSeed,
}
impl NativeConfigurationInput {
    #[allow(
        clippy::too_many_arguments,
        reason = "The configuration captures independent gas limits, chain settings, and fork rules."
    )]
    pub(crate) fn capture(
        block_gas_limit: FinalChainGas,
        genesis_timestamp: u64,
        genesis_root: H256,
        enforce: bool,
        ficus: FinalChainBlockNumber,
        accounts: &HashMap<[u8; 20], Account>,
        validators: &[GenesisValidator],
        dpos: &GenesisDposConfig,
        original_sum: Option<DposTokenAmount>,
    ) -> Self {
        let mut accounts: Vec<_> = accounts
            .iter()
            .map(|(address, account)| {
                let Account {
                    balance,
                    nonce: _,
                    storage_root_hash: _,
                    code_hash: _,
                    code_size: _,
                } = account;
                (*address, balance.to_snapshot_bytes())
            })
            .collect();
        accounts.sort_by_key(|entry| entry.0);
        Self {
            block_gas_limit,
            genesis_timestamp,
            genesis_root,
            enforce,
            ficus,
            accounts,
            validators: validators.to_vec(),
            dpos: dpos.clone(),
            original_sum,
        }
    }
    pub(crate) fn finish(self, rewards: &FinalChainRewardsConfig) -> NativeConfigurationSeed {
        NativeConfigurationSeed {
            input: self,
            rewards: rewards.clone(),
        }
    }
}
impl NativeExecutionConfiguration {
    pub(crate) fn canonical_bytes(&self) -> &[u8] {
        &self.canonical
    }
    pub(crate) fn rewards(&self) -> &FinalChainRewardsConfig {
        &self.seed.rewards
    }
    pub(crate) fn ficus_period(&self) -> FinalChainBlockNumber {
        self.seed.input.ficus
    }
    #[cfg(test)]
    pub(crate) fn original_genesis_balance_sum(&self) -> Option<DposTokenAmount> {
        self.seed.input.original_sum
    }
}
impl NativeConfigurationSeed {
    pub(crate) fn fixed(&self, stage: CorrectionStage) -> NativeExecutionConfiguration {
        let tag = match stage {
            CorrectionStage::Historical => 0,
            CorrectionStage::TransientRollback => 1,
            CorrectionStage::SingleSelfDestructRefund => 2,
            CorrectionStage::CheckedReturnDataCopy => 3,
            CorrectionStage::BoundedFalconAbi => 4,
            CorrectionStage::SlashingHardError => 5,
        };
        self.encode(0, |stream| raw(stream, &[tag]))
    }
    pub(crate) fn activation(
        &self,
        activation: Option<FinalChainBlockNumber>,
    ) -> NativeExecutionConfiguration {
        self.encode(1, |stream| {
            stream.begin_list(usize::from(activation.is_some()));
            if let Some(period) = activation {
                raw(stream, &period.as_u64().to_be_bytes());
            }
        })
    }
    fn encode(&self, tag: u8, policy: impl FnOnce(&mut RlpStream)) -> NativeExecutionConfiguration {
        let input = &self.input;
        let mut stream = RlpStream::new_list(13);
        raw(
            &mut stream,
            b"rustaxa-final-chain-constructor-configuration",
        );
        raw(&mut stream, &1u16.to_be_bytes());
        raw(&mut stream, &input.block_gas_limit.as_u64().to_be_bytes());
        raw(&mut stream, &input.genesis_timestamp.to_be_bytes());
        raw(&mut stream, input.genesis_root.as_bytes());
        raw(&mut stream, &[u8::from(input.enforce)]);
        raw(&mut stream, &input.ficus.as_u64().to_be_bytes());
        stream.begin_list(input.accounts.len());
        for (address, balance) in &input.accounts {
            stream.begin_list(2);
            raw(&mut stream, address);
            raw(&mut stream, balance);
        }
        stream.begin_list(input.validators.len());
        for validator in &input.validators {
            let GenesisValidator {
                address,
                vrf_key,
                total_stake,
                delegations,
                metadata,
            } = validator;
            let GenesisValidatorMetadata {
                owner,
                commission,
                description,
                endpoint,
            } = metadata;
            stream.begin_list(8);
            raw(&mut stream, address);
            raw(&mut stream, vrf_key);
            raw(&mut stream, total_stake);
            stream.begin_list(delegations.len());
            for (address, stake) in delegations {
                stream.begin_list(2);
                raw(&mut stream, address);
                raw(&mut stream, stake);
            }
            raw(&mut stream, owner);
            raw(&mut stream, &commission.to_be_bytes());
            raw(&mut stream, description.as_bytes());
            raw(&mut stream, endpoint.as_bytes());
        }
        encode_dpos(&mut stream, &input.dpos);
        encode_rewards(&mut stream, &self.rewards);
        option_amount(&mut stream, input.original_sum);
        stream.begin_list(2);
        raw(&mut stream, &[tag]);
        policy(&mut stream);
        NativeExecutionConfiguration {
            canonical: stream.out().to_vec(),
            seed: self.clone(),
        }
    }
}
fn raw(stream: &mut RlpStream, bytes: &[u8]) {
    stream.append(&bytes);
}
fn option_amount(stream: &mut RlpStream, amount: Option<DposTokenAmount>) {
    stream.begin_list(usize::from(amount.is_some()));
    if let Some(value) = amount {
        raw(stream, &value.to_fixed_be_bytes());
    }
}
fn encode_dpos(stream: &mut RlpStream, value: &GenesisDposConfig) {
    let GenesisDposConfig {
        eligibility_balance_threshold,
        vote_eligibility_balance_step,
        validator_maximum_stake,
        minimum_deposit,
        commission_change_delta,
        commission_change_frequency,
        delegation_delay,
        dag_vdf_sortition_total_vote_count_until_period,
    } = value;
    stream.begin_list(8);
    raw(stream, &eligibility_balance_threshold.to_fixed_be_bytes());
    raw(stream, &vote_eligibility_balance_step.to_fixed_be_bytes());
    raw(stream, &validator_maximum_stake.to_fixed_be_bytes());
    raw(stream, &minimum_deposit.to_fixed_be_bytes());
    raw(stream, &commission_change_delta.to_be_bytes());
    raw(stream, &commission_change_frequency.to_be_bytes());
    raw(stream, &delegation_delay.to_be_bytes());
    raw(
        stream,
        &dag_vdf_sortition_total_vote_count_until_period
            .as_u64()
            .to_be_bytes(),
    );
}
fn encode_rewards(stream: &mut RlpStream, value: &FinalChainRewardsConfig) {
    let FinalChainRewardsConfig {
        committee_size,
        magnolia_period,
        phalaenopsis_period,
        aspen_part_one_period,
        fix_claim_all_block_num,
        fix_redelegate_block_num,
        aspen_part_two_period,
        redelegations,
        max_block_author_reward_percent,
        dag_proposers_reward_percent,
        yield_percentage,
        dpos_blocks_per_year,
        dpos_delegation_locking_period,
        cornus_period,
        cornus_delegation_locking_period,
        genesis_balance_sum,
        aspen_max_supply,
        aspen_generated_rewards,
        cacti_period,
        cacti_delegation_locking_period,
        magnolia_jail_time,
        cacti_jail_time,
        rewards_distribution_frequency,
    } = value;
    stream.begin_list(23);
    raw(stream, &committee_size.to_be_bytes());
    raw(stream, &magnolia_period.as_u64().to_be_bytes());
    raw(stream, &phalaenopsis_period.as_u64().to_be_bytes());
    raw(stream, &aspen_part_one_period.as_u64().to_be_bytes());
    raw(stream, &fix_claim_all_block_num.as_u64().to_be_bytes());
    raw(stream, &fix_redelegate_block_num.as_u64().to_be_bytes());
    raw(stream, &aspen_part_two_period.as_u64().to_be_bytes());
    stream.begin_list(redelegations.len());
    for RedelegationCorrection {
        validator,
        delegator,
        amount,
    } in redelegations
    {
        stream.begin_list(3);
        raw(stream, validator);
        raw(stream, delegator);
        raw(stream, &amount.to_fixed_be_bytes());
    }
    raw(stream, &max_block_author_reward_percent.to_be_bytes());
    raw(stream, &dag_proposers_reward_percent.to_be_bytes());
    raw(stream, &yield_percentage.to_be_bytes());
    raw(stream, &dpos_blocks_per_year.to_be_bytes());
    raw(stream, &dpos_delegation_locking_period.to_be_bytes());
    raw(stream, &cornus_period.as_u64().to_be_bytes());
    raw(stream, &cornus_delegation_locking_period.to_be_bytes());
    option_amount(stream, *genesis_balance_sum);
    raw(stream, &aspen_max_supply.to_fixed_be_bytes());
    raw(stream, &aspen_generated_rewards.to_fixed_be_bytes());
    raw(stream, &cacti_period.as_u64().to_be_bytes());
    raw(stream, &cacti_delegation_locking_period.to_be_bytes());
    raw(stream, &magnolia_jail_time.to_be_bytes());
    raw(stream, &cacti_jail_time.to_be_bytes());
    stream.begin_list(rewards_distribution_frequency.len());
    for (period, frequency) in rewards_distribution_frequency {
        stream.begin_list(2);
        raw(stream, &period.as_u64().to_be_bytes());
        raw(stream, &frequency.to_be_bytes());
    }
}

#[cfg(test)]
mod tests;
