//! Preserves the public genesis projection of the Rust-enabled host.

use anyhow::Result;
use rustaxa_config::HostStartupSettings;
use rustaxa_public_api::rpc::taraxa::TaraxaRpcConfig;
use rustaxa_types::{codec::rlp::dag::DagBlockRlp, dag::DagBlock};
use serde_json::{Value, json};

const FICUS_ACTIVATION_PERIOD: u64 = 10;
const PILLAR_BLOCKS_INTERVAL: u64 = 10;

/// Builds the metadata for Taraxa RPC methods from the public host settings.
/// The Rust-enabled host projects four selected genesis fields onto defaults.
/// The consensus owner uses its complete validated genesis independently.
pub(super) fn taraxa_config(
    settings: &HostStartupSettings,
    version: &Value,
) -> Result<TaraxaRpcConfig> {
    let block = DagBlock::try_from(DagBlockRlp::new(&settings.signed_dag_block))?;
    let disabled = "0xffffffffffffffff";
    let genesis = json!({
        "chain_id": settings.chain_id,
        "dag": {
            "block_proposer": {"shard": "0x1"},
            "gas_limit": quantity(settings.dag_gas_limit),
        },
        "dag_genesis_block": {
            "level": quantity(block.level),
            "pivot": format!("{:#x}", block.pivot),
            "sig": format!("0x{}", hex::encode(block.signature)),
            "timestamp": quantity(block.timestamp),
            "tips": block.tips.iter().map(|tip| format!("{tip:#x}")).collect::<Vec<_>>(),
            "transactions": [],
            "trx_estimations": quantity(block.gas_estimation),
        },
        "dpos": {
            "blocks_per_year": "0x66621b",
            "commission_change_delta": "0x0",
            "commission_change_frequency": "0x0",
            "dag_proposers_reward": "0x0",
            "delegation_delay": quantity(u64::from(settings.delegation_delay)),
            "delegation_locking_period": "0x5",
            "eligibility_balance_threshold": "0x3b9aca00",
            "initial_validators": [],
            "max_block_author_reward": "0x0",
            "minimum_deposit": "0x0",
            "validator_maximum_stake": "0x84595161401484a000000",
            "vote_eligibility_balance_step": "0x3b9aca00",
            "yield_percentage": "0x14",
        },
        "evm_chain_config": {},
        "gas_price": {"blocks": 200, "minimum_price": 1, "percentile": 60},
        "hardforks": {
            "aspen_hf": {
                "block_num_part_one": "0x0",
                "block_num_part_two": "0x0",
                "generated_rewards": "0x0",
                "max_supply": "0x26c62ad77dc602dae0000000",
            },
            "cacti_hf": {
                "block_num": "0x0",
                "block_propagation_max": "0x4268",
                "block_propagation_min": "0xfa0",
                "consensus_delay": "0x190",
                "delegation_locking_period": "0x3d860",
                "jail_time": "0x3d860",
                "lambda_change": "0xa",
                "lambda_change_interval": "0xa",
                "lambda_default": "0x7d0",
                "lambda_max": "0x5dc",
                "lambda_min": "0x1f4",
            },
            "cornus_hf": {
                "block_num": disabled,
                "dag_gas_limit": "0x0",
                "delegation_locking_period": "0x5",
                "pbft_gas_limit": "0x0",
            },
            "ficus_hf": {
                "block_num": quantity(FICUS_ACTIVATION_PERIOD),
                "bridge_contract_address": "0x0000000000000000000000000000000000000000",
                "pillar_blocks_interval": quantity(PILLAR_BLOCKS_INTERVAL),
            },
            "fix_claim_all_block_num": disabled,
            "fix_redelegate_block_num": disabled,
            "initial_validators": [],
            "magnolia_hf": {"block_num": disabled, "jail_time": "0x0"},
            "phalaenopsis_hf_block_num": disabled,
            "rewards_distribution_frequency": {},
            "soleirolia_hf": {
                "block_num": disabled, "trx_max_gas_limit": "0x1e0a6e0", "trx_min_gas_price": "0x1",
            },
        },
        "initial_balances": {},
        "pbft": {
            "committee_size": "0x5",
            "dag_blocks_size": "0x64",
            "gas_limit": "0x12c684c0",
            "ghost_path_move_back": "0x1",
            "lambda_ms": "0x7d0",
            "number_of_proposers": "0x14",
        },
        "sortition": {
            "changes_count_for_average": 10,
            "changing_interval": 200,
            "computation_interval": 50,
            "dag_efficiency_targets": [6900, 7100],
            "vdf": {
                "difficulty_max": 21, "difficulty_min": 16, "difficulty_stale": 22, "lambda_bound": "0x64",
            },
            "vrf": {"threshold_upper": "0x2710"},
        },
    });
    Ok(TaraxaRpcConfig {
        protocol_version: u64::from(crate::VERSION.network),
        version: version.clone(),
        genesis,
        ficus_activation_period: FICUS_ACTIVATION_PERIOD,
        pillar_blocks_interval: PILLAR_BLOCKS_INTERVAL,
    })
}

fn quantity(value: u64) -> String {
    format!("{value:#x}")
}
