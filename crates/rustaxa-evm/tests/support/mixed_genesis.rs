//! Test-only bootstrap helpers for the mixed Go genesis observer fixture.
//!
//! The helpers construct the Rust FinalChain from the fixture's configured
//! effective allocations and independently create the concrete state from the
//! observed Go account, code and raw-slot rows.  They deliberately do not
//! hydrate FinalChain from the concrete reader: recovery owns that sequencing.

use std::{collections::BTreeMap, path::Path, sync::Arc};

use anyhow::{Context, Result, ensure};
use ethereum_types::{H256, U256};
use num_bigint::BigUint;
use revm::primitives::keccak256;
use rlp::RlpStream;
use rustaxa_consensus::{
    FinalChain, FinalChainRewardsConfig, GenesisAccount, GenesisDposConfig, GenesisValidator,
};
use rustaxa_storage::{
    ConcreteAccountMutation, ConcreteCodeInsertion, ConcreteStateLifecycle,
    ConcreteStateMutationBatch, ConcreteStorageMutation, Config, Storage,
};
use rustaxa_types::{
    FinalChainAccountBalance, FinalChainBlockNumber, FinalChainNonce, GenesisValidatorMetadata,
    concrete_lifecycle::ConcreteStorageSlot,
    concrete_state::{
        ConcreteAccount, ConcreteAccountBalance, ConcreteAccountRecord, ConcreteStorageKey,
    },
};
use serde_json::Value;

#[path = "mixed_genesis/concrete_rows.rs"]
mod concrete_rows;

pub(super) use concrete_rows::construct_concrete;

pub(super) fn duration_active_rules(fixture: &Value, period: u64) -> Result<Option<(u64, bool)>> {
    if fixture["profile"] != "synthetic_mainnet_era" || fixture["scenario"] != "magnolia_duration" {
        return Ok(None);
    }
    let config = &fixture["configuration"];
    let cornus = &config["hardforks"]["cornus"];
    ensure!(
        config["block_gas_limit"] == 2_100_000_000_u64
            && cornus["block"] == 15_610_000_u64
            && cornus["pbft_gas_limit"] == 2_100_000_000_u64,
        "duration gas configuration"
    );
    ensure!(
        (5_729_994..=5_893_468).contains(&period),
        "duration gas period"
    );
    let cornus_block = cornus["block"].as_u64().context("Cornus block")?;
    ensure!(5_893_468 < cornus_block, "duration crosses Cornus");
    Ok(Some(historical_gas_rules(
        period,
        cornus_block,
        2_100_000_000,
    )))
}

pub(super) fn historical_gas_rules(period: u64, cornus: u64, configured: u64) -> (u64, bool) {
    if period < cornus {
        (315_000_000, false)
    } else {
        (configured, true)
    }
}

const DPOS: [u8; 20] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xfe,
];
const FIXTURE_GENESIS_HASH: [u8; 32] = [7; 32];

/// Opens an empty FinalChain database with the fixture's configured genesis.
///
/// On a fresh `path`, the helper initializes the fixture's fixed genesis
/// metadata hash. On an existing path, it first requires that same metadata
/// hash before constructing the chain; it never adopts a foreign database.
/// `fixture` supplies configuration, allocations and validator inputs. The
/// returned chain has no concrete-account hydration; callers must complete
/// recovery before separately hydrating it from the concrete reader.
pub(super) fn open_chain(path: &Path, fixture: &Value) -> Result<(Arc<Storage>, FinalChain)> {
    let configuration = object(fixture, "configuration")?;
    let inputs = object(fixture, "inputs")?;
    let genesis = object(fixture, "genesis")?;
    let dpos = object(configuration, "dpos")?;
    let hardforks = object(configuration, "hardforks")?;
    let initial_validator = object(inputs, "initial_validator")?;

    let original_allocations = array(inputs, "genesis_allocations")?
        .iter()
        .map(|row| Ok((fixed_hex(row, "address")?, decimal(row, "balance")?)))
        .collect::<Result<BTreeMap<[u8; 20], U256>>>()?;
    let mut effective_allocations = original_allocations.clone();
    let validator_rows = match inputs.get("initial_validators") {
        Some(rows) => rows
            .as_array()
            .context("initial validators")?
            .iter()
            .collect::<Vec<_>>(),
        None => vec![initial_validator],
    };
    let mut validators = Vec::new();
    let mut total_stake = U256::zero();
    for row in validator_rows {
        let delegations = array(row, "delegations")?
            .iter()
            .map(|entry| Ok((fixed_hex(entry, "delegator")?, decimal(entry, "amount")?)))
            .collect::<Result<Vec<([u8; 20], U256)>>>()?;
        let mut stake = U256::zero();
        for (delegator, amount) in &delegations {
            stake = stake
                .checked_add(*amount)
                .context("validator stake overflow")?;
            let balance = effective_allocations
                .get_mut(delegator)
                .context("unfunded genesis delegator")?;
            *balance = balance
                .checked_sub(*amount)
                .context("genesis delegation exceeds allocation")?;
        }
        total_stake = total_stake
            .checked_add(stake)
            .context("total stake overflow")?;
        validators.push(GenesisValidator {
            address: fixed_hex(row, "address")?,
            vrf_key: fixed_hex(row, "vrf_key")?,
            total_stake: stake.to_big_endian().to_vec(),
            delegations: delegations
                .iter()
                .map(|(a, n)| (*a, n.to_big_endian().to_vec()))
                .collect(),
            metadata: GenesisValidatorMetadata {
                owner: fixed_hex(row, "owner")?,
                commission: number(row, "commission")?
                    .try_into()
                    .context("commission fits u16")?,
                description: row
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                endpoint: row
                    .get("endpoint")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
            },
        });
    }

    let mut genesis_accounts = Vec::new();
    for row in array(object(genesis, "native_catalog")?, "accounts")? {
        if row.get("present") != Some(&Value::Bool(true)) {
            continue;
        }
        let address = fixed_hex(row, "address")?;
        let observed = decimal(row, "balance")?;
        let configured = if address == DPOS {
            // The constructor credits total stake exactly once. A real configured
            // DPoS allocation remains an independent input and is retained.
            original_allocations
                .get(&address)
                .copied()
                .unwrap_or_default()
        } else if let Some(balance) = effective_allocations.get(&address) {
            *balance
        } else {
            // Go can install a zero-balance code account. Keep it as an
            // explicit FinalChain input, but never synthesize a positive
            // allocation outside the configured genesis allocation set.
            ensure!(
                observed.is_zero(),
                "Go-present account {} lacks configured allocation",
                hex::encode(address)
            );
            U256::zero()
        };
        let expected = if address == DPOS {
            configured
                .checked_add(total_stake)
                .context("configured DPoS allocation plus stake overflows uint256")?
        } else {
            configured
        };
        ensure!(
            expected == observed,
            "effective allocation differs from Go genesis account {}",
            hex::encode(address)
        );
        genesis_accounts.push(GenesisAccount {
            address,
            balance: account_balance(configured)?,
        });
    }

    let genesis_dpos = GenesisDposConfig {
        eligibility_balance_threshold: decimal(dpos, "eligibility_balance_threshold")?.into(),
        vote_eligibility_balance_step: decimal(dpos, "vote_eligibility_balance_step")?.into(),
        validator_maximum_stake: decimal(dpos, "validator_maximum_stake")?.into(),
        minimum_deposit: decimal(dpos, "minimum_deposit")?.into(),
        commission_change_delta: number(dpos, "commission_change_delta")?
            .try_into()
            .context("commission delta fits u16")?,
        commission_change_frequency: number(dpos, "commission_change_frequency")?
            .try_into()
            .context("commission frequency fits u32")?,
        delegation_delay: number(dpos, "delegation_delay")?,
        dag_vdf_sortition_total_vote_count_until_period: FinalChainBlockNumber::GENESIS,
    };
    let aspen = object(hardforks, "aspen")?;
    let cornus = object(hardforks, "cornus")?;
    let magnolia = object(hardforks, "magnolia")?;
    let cacti = object(hardforks, "cacti")?;
    let rewards = FinalChainRewardsConfig {
        committee_size: number(configuration, "committee_size")?
            .try_into()
            .context("committee size fits u32")?,
        magnolia_period: number(magnolia, "block")?.into(),
        phalaenopsis_period: number(hardforks, "phalaenopsis_block")?.into(),
        aspen_part_one_period: number(aspen, "part_one_block")?.into(),
        fix_claim_all_block_num: number(hardforks, "fix_claim_all_block")?.into(),
        fix_redelegate_block_num: number(hardforks, "fix_redelegate_block")?.into(),
        aspen_part_two_period: checked_u64(
            decimal(aspen, "part_two_block")?,
            "Aspen part two period",
        )?
        .into(),
        max_block_author_reward_percent: number(dpos, "max_block_author_reward_percent")?
            .try_into()
            .context("author reward fits u16")?,
        dag_proposers_reward_percent: number(dpos, "dag_proposers_reward_percent")?
            .try_into()
            .context("DAG reward fits u16")?,
        yield_percentage: number(dpos, "yield_percentage")?
            .try_into()
            .context("yield fits u16")?,
        dpos_blocks_per_year: number(dpos, "blocks_per_year")?
            .try_into()
            .context("blocks per year fits u32")?,
        dpos_delegation_locking_period: number(dpos, "delegation_locking_period")?,
        cornus_period: number(cornus, "block")?.into(),
        cornus_delegation_locking_period: number(cornus, "delegation_locking_period")?,
        genesis_balance_sum: Some(
            original_allocations
                .values()
                .try_fold(U256::zero(), |sum, value| {
                    sum.checked_add(*value)
                        .context("configured genesis allocation sum overflows uint256")
                })?
                .into(),
        ),
        aspen_max_supply: decimal(aspen, "max_supply")?.into(),
        aspen_generated_rewards: decimal(aspen, "generated_rewards")?.into(),
        cacti_period: checked_u64(decimal(cacti, "block")?, "Cacti period")?.into(),
        cacti_delegation_locking_period: number(cacti, "delegation_locking_period")?,
        magnolia_jail_time: number(magnolia, "jail_time")?,
        cacti_jail_time: number(cacti, "jail_time")?,
        rewards_distribution_frequency: array(hardforks, "rewards_distribution_frequency")?
            .iter()
            .map(|row| {
                Ok((
                    number(row, "start_period")?.into(),
                    number(row, "frequency")?
                        .try_into()
                        .context("frequency fits u32")?,
                ))
            })
            .collect::<Result<Vec<_>>>()?,
        ..Default::default()
    };

    let existing_path = path.exists();
    let fixture_genesis_hash = if fixture["profile"] == "synthetic_mainnet_era" {
        if fixture["oracle_lifecycle"] == "public_batched" {
            keccak256(serde_json::to_vec(&(
                configuration,
                inputs,
                "public_batched",
            ))?)
            .0
        } else {
            keccak256(serde_json::to_vec(&(configuration, inputs))?).0
        }
    } else {
        FIXTURE_GENESIS_HASH
    };
    let storage = Arc::new(Storage::new(Config::new(path.to_path_buf()))?);
    match storage.metadata().genesis_hash()? {
        Some(existing) => ensure!(
            existing == fixture_genesis_hash,
            "existing application metadata has a different genesis hash"
        ),
        None if !existing_path => storage
            .metadata()
            .set_genesis_hash_if_empty(&fixture_genesis_hash)?,
        None => anyhow::bail!("existing application database has no genesis metadata"),
    }
    let mut chain = FinalChain::new_with_genesis_state_root_and_ficus_activation(
        storage.clone(),
        duration_active_rules(fixture, 5_729_994)?
            .map_or(number(configuration, "block_gas_limit")?, |rules| rules.0)
            .into(),
        0,
        H256(fixed_hex(genesis, "root")?),
        true,
        genesis_accounts,
        validators,
        genesis_dpos,
        rewards,
        number(object(hardforks, "ficus")?, "block")?.into(),
    )?;
    if fixture["oracle_lifecycle"] == "public_batched" {
        ensure!(
            fixture["profile"] == "synthetic_mainnet_era",
            "bounded batched fixture profile"
        );
        chain.configure_synthetic_batched_lifecycle();
    }
    Ok((storage, chain))
}

/// Creates a fresh concrete database from actual observer rows and verifies its root.
///
/// `path` must be absent. `chain` supplies the derived concrete-chain identity.
/// The helper uses logical raw keys from `native_catalog`, not hashed trie paths,
/// and passes no expected root to storage before comparing the computed result.
pub(super) fn fresh_concrete(
    path: &Path,
    chain: &FinalChain,
    fixture: &Value,
) -> Result<ConcreteStateLifecycle> {
    construct_concrete(path, chain, fixture, None)
}

fn account_balance(value: U256) -> Result<FinalChainAccountBalance> {
    FinalChainAccountBalance::from_cpp_genesis_bytes(&value.to_big_endian())
        .context("fixture balance fits FinalChain genesis boundary")
}

fn object<'a>(value: &'a Value, field: &str) -> Result<&'a Value> {
    value
        .get(field)
        .filter(|value| value.is_object())
        .with_context(|| format!("{field} must be an object"))
}

fn array<'a>(value: &'a Value, field: &str) -> Result<&'a Vec<Value>> {
    value
        .get(field)
        .and_then(Value::as_array)
        .with_context(|| format!("{field} must be an array"))
}

fn string<'a>(value: &'a Value, field: &str) -> Result<&'a str> {
    value
        .get(field)
        .and_then(Value::as_str)
        .with_context(|| format!("{field} must be a string"))
}

fn number(value: &Value, field: &str) -> Result<u64> {
    value
        .get(field)
        .and_then(Value::as_u64)
        .with_context(|| format!("{field} must be a u64"))
}

fn decimal(value: &Value, field: &str) -> Result<U256> {
    U256::from_dec_str(string(value, field)?)
        .with_context(|| format!("{field} must be uint256 decimal"))
}

fn checked_u64(value: U256, field: &str) -> Result<u64> {
    ensure!(value <= U256::from(u64::MAX), "{field} exceeds u64");
    Ok(value.low_u64())
}

fn nonce(row: &Value) -> Result<FinalChainNonce> {
    let value = BigUint::parse_bytes(string(row, "nonce")?.as_bytes(), 10)
        .context("Go account nonce is decimal")?;
    let bytes = if value == BigUint::default() {
        Vec::new()
    } else {
        value.to_bytes_be()
    };
    FinalChainNonce::from_bytes(&bytes).context("Go account nonce is canonical")
}

fn bytes(value: &Value, field: &str) -> Result<Vec<u8>> {
    hex::decode(string(value, field)?).with_context(|| format!("{field} must be hexadecimal"))
}

fn fixed_hex<const N: usize>(value: &Value, field: &str) -> Result<[u8; N]> {
    let bytes = bytes(value, field)?;
    bytes.try_into().map_err(|bytes: Vec<u8>| {
        anyhow::anyhow!("{field} must contain {N} bytes, got {}", bytes.len())
    })
}

fn optional_fixed_hex<const N: usize>(value: &Value, field: &str) -> Result<Option<[u8; N]>> {
    match value.get(field) {
        Some(Value::String(raw)) => {
            let bytes = hex::decode(raw).with_context(|| format!("{field} must be hexadecimal"))?;
            Ok(Some(bytes.try_into().map_err(|bytes: Vec<u8>| {
                anyhow::anyhow!("{field} must contain {N} bytes, got {}", bytes.len())
            })?))
        }
        Some(Value::Null) | None => Ok(None),
        Some(_) => anyhow::bail!("{field} must be a string or null"),
    }
}
