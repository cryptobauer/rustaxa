//! Select the whole fork schedule from the preset for the file's chain ID.

use super::input::{amount, field_bytes, integer};
use anyhow::{Context, Result, ensure};
use ethereum_types::U256;
use serde_json::Value;
use std::collections::BTreeMap;

const DEVNET: &str = include_str!(
    "../../../../../libraries/cli/include/cli/config_jsons/devnet/devnet_genesis.json"
);
const DISABLED: u64 = u64::MAX;

pub(crate) struct ForkSchedule {
    pub fix_redelegate: u64,
    pub fix_claim_all: u64,
    pub phalaenopsis: u64,
    pub magnolia: u64,
    pub magnolia_jail_time: u64,
    pub aspen_one: u64,
    pub aspen_two: u64,
    pub max_supply: U256,
    pub generated_rewards: U256,
    pub ficus: u64,
    pub pillar_interval: u64,
    pub bridge_address: [u8; 20],
    pub cornus: u64,
    pub cornus_delegation_locking_period: u64,
    pub cornus_dag_gas_limit: u64,
    pub cornus_pbft_gas_limit: u64,
    pub soleirolia: u64,
    pub transaction_min_gas_price: u64,
    pub transaction_max_gas: u64,
    pub cacti: Cacti,
    pub frequencies: BTreeMap<u64, u32>,
    pub redelegations: Vec<Redelegation>,
}

pub(crate) struct Cacti {
    pub activation: u64,
    pub lambda_min: u64,
    pub lambda_max: u64,
    pub lambda_default: u64,
    pub lambda_change_interval: u64,
    pub lambda_change: u64,
    pub propagation_min: u32,
    pub propagation_max: u32,
    pub consensus_delay: u64,
    pub delegation_locking_period: u64,
    pub jail_time: u32,
}

pub(crate) struct Redelegation {
    pub validator: [u8; 20],
    pub delegator: [u8; 20],
    pub amount: U256,
}

impl ForkSchedule {
    pub(super) fn for_chain(chain_id: u64) -> Result<Self> {
        ensure!(chain_id == 843, "this TOML startup route supports devnet");
        let preset: Value =
            serde_json::from_str(DEVNET).context("invalid embedded devnet genesis")?;
        Self::decode(&preset["hardforks"])
    }

    fn decode(forks: &Value) -> Result<Self> {
        let magnolia = &forks["magnolia_hf"];
        let aspen = &forks["aspen_hf"];
        let ficus = &forks["ficus_hf"];
        let cornus = &forks["cornus_hf"];
        let soleirolia = &forks["soleirolia_hf"];
        let cacti = &forks["cacti_hf"];
        let frequencies = forks["rewards_distribution_frequency"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(key, value)| {
                let period = key.parse().context("invalid reward frequency period")?;
                Ok((period, integer(value, "rewards_distribution_frequency")?))
            })
            .collect::<Result<_>>()?;
        let redelegations = forks["redelegations"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|entry| {
                Ok(Redelegation {
                    validator: field_bytes(&entry["validator"], "redelegation.validator")?,
                    delegator: field_bytes(&entry["delegator"], "redelegation.delegator")?,
                    amount: amount(&entry["amount"], "redelegation.amount")?,
                })
            })
            .collect::<Result<_>>()?;
        Ok(Self {
            fix_redelegate: activation(forks, "fix_redelegate_block_num"),
            fix_claim_all: activation(forks, "fix_claim_all_block_num"),
            phalaenopsis: activation(forks, "phalaenopsis_hf_block_num"),
            magnolia: activation(magnolia, "block_num"),
            magnolia_jail_time: integer(&magnolia["jail_time"], "magnolia_hf.jail_time")?,
            aspen_one: activation(aspen, "block_num_part_one"),
            aspen_two: activation(aspen, "block_num_part_two"),
            max_supply: amount(&aspen["max_supply"], "aspen_hf.max_supply")?,
            generated_rewards: amount(&aspen["generated_rewards"], "aspen_hf.generated_rewards")?,
            ficus: activation(ficus, "block_num"),
            pillar_interval: integer(
                &ficus["pillar_blocks_interval"],
                "ficus_hf.pillar_blocks_interval",
            )?,
            bridge_address: field_bytes(
                &ficus["bridge_contract_address"],
                "ficus_hf.bridge_contract_address",
            )?,
            cornus: activation(cornus, "block_num"),
            cornus_delegation_locking_period: integer(
                &cornus["delegation_locking_period"],
                "cornus_hf.delegation_locking_period",
            )?,
            cornus_dag_gas_limit: integer(&cornus["dag_gas_limit"], "cornus_hf.dag_gas_limit")?,
            cornus_pbft_gas_limit: integer(&cornus["pbft_gas_limit"], "cornus_hf.pbft_gas_limit")?,
            soleirolia: activation(soleirolia, "block_num"),
            transaction_min_gas_price: integer(
                &soleirolia["trx_min_gas_price"],
                "soleirolia_hf.trx_min_gas_price",
            )?,
            transaction_max_gas: integer(
                &soleirolia["trx_max_gas_limit"],
                "soleirolia_hf.trx_max_gas_limit",
            )?,
            cacti: Cacti {
                activation: activation(cacti, "block_num"),
                lambda_min: integer(&cacti["lambda_min"], "cacti_hf.lambda_min")?,
                lambda_max: integer(&cacti["lambda_max"], "cacti_hf.lambda_max")?,
                lambda_default: integer(&cacti["lambda_default"], "cacti_hf.lambda_default")?,
                lambda_change_interval: integer(
                    &cacti["lambda_change_interval"],
                    "cacti_hf.lambda_change_interval",
                )?,
                lambda_change: integer(&cacti["lambda_change"], "cacti_hf.lambda_change")?,
                propagation_min: integer(
                    &cacti["block_propagation_min"],
                    "cacti_hf.block_propagation_min",
                )?,
                propagation_max: integer(
                    &cacti["block_propagation_max"],
                    "cacti_hf.block_propagation_max",
                )?,
                consensus_delay: integer(&cacti["consensus_delay"], "cacti_hf.consensus_delay")?,
                delegation_locking_period: integer(
                    &cacti["delegation_locking_period"],
                    "cacti_hf.delegation_locking_period",
                )?,
                jail_time: integer(&cacti["jail_time"], "cacti_hf.jail_time")?,
            },
            frequencies,
            redelegations,
        })
    }

    pub(super) fn validate(&self, delegation_delay: u64) -> Result<()> {
        if self.ficus != DISABLED {
            ensure!(
                self.ficus >= delegation_delay,
                "ficus_hf.block_num is below delegation delay"
            );
            ensure!(
                self.pillar_interval > 1,
                "ficus_hf.pillar_blocks_interval must exceed one"
            );
            ensure!(
                self.ficus.is_multiple_of(self.pillar_interval),
                "ficus_hf.block_num is not aligned to the pillar interval"
            );
        }
        ensure!(
            self.frequencies.values().all(|&frequency| frequency != 0),
            "reward distribution frequency must be positive"
        );
        if self.cacti.activation != DISABLED && self.cacti.activation > 1 {
            let frequency = self
                .frequencies
                .range(..=self.cacti.activation)
                .next_back()
                .map_or(1, |(_, &value)| u64::from(value));
            ensure!(
                frequency == 1 || self.cacti.activation % frequency == 1,
                "cacti_hf.block_num is not aligned to reward distribution"
            );
        }
        Ok(())
    }
}

fn activation(table: &Value, field: &str) -> u64 {
    table[field].as_u64().unwrap_or(DISABLED)
}
