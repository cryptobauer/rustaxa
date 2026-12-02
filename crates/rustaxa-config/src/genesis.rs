//! Select the chain and derive identities from the existing genesis document.

pub(super) mod forks;
mod input;
use crate::presets;

use anyhow::{Context, Result, ensure};
use ethereum_types::{H160, H256, U256};
use forks::ForkSchedule;
use input::{amount, bytes, dag_gas_estimation, field_bytes, integer};
use rustaxa_types::codec::rlp::dag::encode_signed_dag_block;
use rustaxa_types::codec::rlp::genesis::{
    GenesisDpos, GenesisValidator, StorageGenesis, encode_default_genesis_vdf,
    encode_storage_genesis,
};
use rustaxa_types::dag::DagBlock;
use rustaxa_types::keccak256;
use serde_json::Value;
use std::collections::BTreeMap;
#[cfg(test)]
use std::fs;
#[cfg(test)]
use std::path::Path;

pub(super) struct Genesis {
    pub chain_id: u64,
    pub dag_block: DagBlock,
    pub gas_price: [u64; 3],
    pub sortition: Sortition,
    pub pbft: Pbft,
    pub initial_balances: BTreeMap<H160, U256>,
    pub dpos: GenesisDpos,
    pub dag_gas_limit: u64,
    pub dag_shard: u16,
    pub forks: ForkSchedule,
}

pub(super) struct Sortition {
    pub threshold_upper: u16,
    pub difficulty_min: u16,
    pub difficulty_max: u16,
    pub difficulty_stale: u16,
    pub lambda_bound: u16,
    pub changes_count_for_average: u16,
    pub targets: [u16; 2],
    pub changing_interval: u16,
    pub computation_interval: u16,
}

pub(super) struct Pbft {
    pub lambda_ms: u32,
    pub committee_size: u32,
    pub number_of_proposers: u32,
    pub dag_blocks_size: u32,
    pub ghost_path_move_back: u32,
    pub gas_limit: u64,
}

impl Genesis {
    /// Load a separate genesis file and select its effective fork schedule.
    #[cfg(test)]
    pub(super) fn load(path: &Path) -> Result<Self> {
        let file = fs::File::open(path)
            .with_context(|| format!("cannot open genesis at {}", path.display()))?;
        let input: Value = serde_json::from_reader(file)
            .with_context(|| format!("cannot decode genesis at {}", path.display()))?;
        Ok(Self::prepare(Some(input), presets::MAINNET)?.0)
    }

    /// Validate the selected genesis and return the document if it was generated or its forks changed.
    /// An existing document supplies the chain ID. Only the embedded preset supplies its fork schedule.
    pub(super) fn prepare(
        input: Option<Value>,
        generation_chain: u64,
    ) -> Result<(Self, Option<Value>)> {
        let (chain, document, changed) = match input {
            Some(mut document) => {
                let chain = u64::from(integer::<u32>(&document["chain_id"], "chain_id")?);
                let mut preset = presets::genesis(chain)?;
                let changed = document["hardforks"] != preset["hardforks"];
                if changed {
                    document["hardforks"] = preset["hardforks"].take();
                }
                (chain, document, changed)
            }
            None => (generation_chain, presets::genesis(generation_chain)?, true),
        };
        let selected = Self::decode(&document, chain)?;
        selected.validate()?;
        Ok((selected, changed.then_some(document)))
    }

    fn decode(input: &Value, chain_id: u64) -> Result<Self> {
        let forks = ForkSchedule::decode(&input["hardforks"])?;
        let dag_block = decode_genesis_block(&input["dag_genesis_block"])?;
        let gas = &input["gas_price"];
        let gas_price = [
            integer(&gas["percentile"], "gas_price.percentile")?,
            integer(&gas["blocks"], "gas_price.blocks")?,
            integer(&gas["minimum_price"], "gas_price.minimum_price")?,
        ];
        let pbft = decode_pbft(&input["pbft"])?;
        let dpos = decode_dpos(&input["dpos"], pbft.lambda_ms)?;
        Ok(Self {
            chain_id,
            dag_block,
            gas_price,
            sortition: decode_sortition(&input["sortition"])?,
            pbft,
            initial_balances: decode_balances(&input["initial_balances"])?,
            dpos,
            dag_gas_limit: integer(&input["dag"]["gas_limit"], "dag.gas_limit")?,
            dag_shard: integer(
                &input["dag"]["block_proposer"]["shard"],
                "dag.block_proposer.shard",
            )?,
            forks,
        })
    }

    fn validate(&self) -> Result<()> {
        ensure!(
            self.gas_price[0] <= 100,
            "gas_price.percentile must be at most 100"
        );
        self.forks.validate(self.dpos.delegation_delay.into())
    }

    pub(super) fn signed_dag_rlp(&self) -> Vec<u8> {
        encode_signed_dag_block(&self.dag_block)
    }

    pub(super) fn canonical_bytes(&self) -> Vec<u8> {
        encode_storage_genesis(&StorageGenesis {
            dag_block: &self.dag_block,
            gas_price: self.gas_price,
            sortition_changes: self.sortition.changes_count_for_average,
            sortition_targets: self.sortition.targets,
            sortition_changing_interval: self.sortition.changing_interval,
            sortition_computation_interval: self.sortition.computation_interval,
            pbft: [
                self.pbft.lambda_ms.into(),
                self.pbft.committee_size.into(),
                self.pbft.number_of_proposers.into(),
                self.pbft.dag_blocks_size.into(),
                self.pbft.ghost_path_move_back.into(),
                self.pbft.gas_limit,
            ],
            chain_id: self.chain_id,
            initial_balances: &self.initial_balances,
            dpos: &self.dpos,
            dag_gas_limit: self.dag_gas_limit,
            dag_shard: self.dag_shard,
        })
    }

    pub(super) fn storage_hash(&self) -> H256 {
        keccak256(&self.canonical_bytes())
    }

    pub(super) fn dag_hash(&self) -> H256 {
        keccak256(&self.signed_dag_rlp())
    }
}

fn decode_genesis_block(block: &Value) -> Result<DagBlock> {
    let level = integer(&block["level"], "dag_genesis_block.level")?;
    ensure!(level == 0, "dag_genesis_block.level must be zero");
    let hashes = |key: &str| -> Result<Vec<H256>> {
        block[key]
            .as_array()
            .with_context(|| format!("dag_genesis_block.{key} must be an array"))?
            .iter()
            .map(|item| field_bytes(item, key).map(H256))
            .collect()
    };
    let result = DagBlock {
        pivot: H256(field_bytes(&block["pivot"], "dag_genesis_block.pivot")?),
        level,
        timestamp: integer(&block["timestamp"], "dag_genesis_block.timestamp")?,
        vdf: encode_default_genesis_vdf(),
        tips: hashes("tips")?,
        // The production genesis inputs specify no DAG transactions.
        transactions: Vec::new(),
        signature: field_bytes(&block["sig"], "dag_genesis_block.sig")?,
        gas_estimation: dag_gas_estimation(&block["gas_estimation"])?,
    };
    for field in ["trxs", "transactions"] {
        ensure!(
            block[field].is_null() || block[field].as_array().is_some_and(Vec::is_empty),
            "dag_genesis_block.{field} must be empty"
        );
    }
    ensure!(
        result.recover_sender().is_some(),
        "PRODUCTION_SELECTED_GENESIS_SIGNATURE_INVALID"
    );
    Ok(result)
}

fn decode_sortition(input: &Value) -> Result<Sortition> {
    let vrf = &input["vrf"];
    let vdf = &input["vdf"];
    Ok(Sortition {
        threshold_upper: integer(&vrf["threshold_upper"], "sortition.vrf.threshold_upper")?,
        difficulty_min: integer(&vdf["difficulty_min"], "sortition.vdf.difficulty_min")?,
        difficulty_max: integer(&vdf["difficulty_max"], "sortition.vdf.difficulty_max")?,
        difficulty_stale: integer(&vdf["difficulty_stale"], "sortition.vdf.difficulty_stale")?,
        lambda_bound: integer(&vdf["lambda_bound"], "sortition.vdf.lambda_bound")?,
        changes_count_for_average: integer(
            &input["changes_count_for_average"],
            "sortition.changes_count_for_average",
        )?,
        targets: [
            integer(
                &input["dag_efficiency_targets"][0],
                "sortition.dag_efficiency_targets[0]",
            )?,
            integer(
                &input["dag_efficiency_targets"][1],
                "sortition.dag_efficiency_targets[1]",
            )?,
        ],
        changing_interval: integer(&input["changing_interval"], "sortition.changing_interval")?,
        computation_interval: integer(
            &input["computation_interval"],
            "sortition.computation_interval",
        )?,
    })
}

fn decode_pbft(input: &Value) -> Result<Pbft> {
    Ok(Pbft {
        lambda_ms: integer(&input["lambda_ms"], "pbft.lambda_ms")?,
        committee_size: integer(&input["committee_size"], "pbft.committee_size")?,
        number_of_proposers: integer(&input["number_of_proposers"], "pbft.number_of_proposers")?,
        dag_blocks_size: integer(&input["dag_blocks_size"], "pbft.dag_blocks_size")?,
        ghost_path_move_back: integer(&input["ghost_path_move_back"], "pbft.ghost_path_move_back")?,
        gas_limit: integer(&input["gas_limit"], "pbft.gas_limit")?,
    })
}

fn decode_balances(input: &Value) -> Result<BTreeMap<H160, U256>> {
    let entries = input.as_object().context("balances must be an object")?;
    let mut result = BTreeMap::new();
    for (address, balance) in entries {
        let account = H160(bytes(address, "account address")?);
        ensure!(
            result
                .insert(account, amount(balance, "account balance")?)
                .is_none(),
            "duplicate balance address"
        );
    }
    Ok(result)
}

fn decode_dpos(input: &Value, lambda_ms: u32) -> Result<GenesisDpos> {
    let validators = input["initial_validators"]
        .as_array()
        .context("dpos.initial_validators must be an array")?
        .iter()
        .map(|entry| {
            Ok(GenesisValidator {
                address: H160(field_bytes(&entry["address"], "validator.address")?),
                owner: H160(field_bytes(&entry["owner"], "validator.owner")?),
                vrf_key: H256(field_bytes(&entry["vrf_key"], "validator.vrf_key")?),
                commission: integer(&entry["commission"], "validator.commission")?,
                endpoint: entry["endpoint"].as_str().unwrap_or_default().into(),
                description: entry["description"].as_str().unwrap_or_default().into(),
                delegations: decode_balances(&entry["delegations"])?,
            })
        })
        .collect::<Result<_>>()?;
    // The storage identity commits to the legacy uint32_t block time and annual block count.
    let block_time_ms = lambda_ms.wrapping_mul(2).wrapping_add(700);
    ensure!(
        block_time_ms != 0,
        "pbft.lambda_ms produces a zero block time"
    );
    let blocks_per_year = (365_u64 * 24 * 60 * 60 * 1000 / u64::from(block_time_ms)) as u32;
    Ok(GenesisDpos {
        eligibility_balance_threshold: amount(
            &input["eligibility_balance_threshold"],
            "dpos.eligibility_balance_threshold",
        )?,
        vote_eligibility_balance_step: amount(
            &input["vote_eligibility_balance_step"],
            "dpos.vote_eligibility_balance_step",
        )?,
        validator_maximum_stake: amount(
            &input["validator_maximum_stake"],
            "dpos.validator_maximum_stake",
        )?,
        minimum_deposit: amount(&input["minimum_deposit"], "dpos.minimum_deposit")?,
        max_block_author_reward: integer(
            &input["max_block_author_reward"],
            "dpos.max_block_author_reward",
        )?,
        dag_proposers_reward: integer(&input["dag_proposers_reward"], "dpos.dag_proposers_reward")?,
        commission_change_delta: integer(
            &input["commission_change_delta"],
            "dpos.commission_change_delta",
        )?,
        commission_change_frequency: integer(
            &input["commission_change_frequency"],
            "dpos.commission_change_frequency",
        )?,
        delegation_delay: integer(&input["delegation_delay"], "dpos.delegation_delay")?,
        delegation_locking_period: integer(
            &input["delegation_locking_period"],
            "dpos.delegation_locking_period",
        )?,
        blocks_per_year,
        yield_percentage: integer(&input["yield_percentage"], "dpos.yield_percentage")?,
        validators,
    })
}

#[cfg(test)]
mod tests;
