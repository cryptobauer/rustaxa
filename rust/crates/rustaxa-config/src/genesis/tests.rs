use super::*;

const QUALIFIED: &str = include_str!(
    "../../../../../tests/py/fixtures/node_configuration/qualified_devnet_genesis.json"
);
const REFERENCE: &str = include_str!(
    "../../../../../tests/py/fixtures/node_configuration/qualified_devnet_identity.json"
);

#[test]
fn qualified_genesis_matches_reference_bytes_and_hashes() {
    let input = serde_json::from_str(QUALIFIED).unwrap();
    let reference: Value = serde_json::from_str(REFERENCE).unwrap();
    let selected = Genesis::prepare(Some(input), 841).unwrap().0;
    assert_eq!(
        hex::encode(selected.canonical_bytes()),
        reference["genesis_rlp"]
    );
    assert_eq!(
        hex::encode(selected.storage_hash()),
        reference["storage_genesis_hash"]
    );
    assert_eq!(
        hex::encode(selected.dag_hash()),
        reference["dag_genesis_hash"]
    );
}

#[test]
fn changed_balance_changes_storage_hash_and_only_the_selected_preset_supplies_forks() {
    let mut input: Value = serde_json::from_str(QUALIFIED).unwrap();
    let selected = Genesis::prepare(Some(input.clone()), 841).unwrap().0;
    input["hardforks"]["ficus_hf"]["block_num"] = 150.into();
    let refreshed = Genesis::prepare(Some(input.clone()), 841).unwrap().0;
    assert_eq!(selected.canonical_bytes(), refreshed.canonical_bytes());
    assert_eq!(selected.forks.ficus, refreshed.forks.ficus);
    input["initial_balances"]["0x1111111111111111111111111111111111111111"] = "0x11".into();
    let changed = Genesis::prepare(Some(input), 841).unwrap().0;
    assert_ne!(selected.storage_hash(), changed.storage_hash());
    assert_eq!(selected.dag_hash(), changed.dag_hash());
}

#[test]
fn all_presets_match_canonical_cpp_bytes_hashes_and_validation() {
    const PRESETS: &[(u64, &str, &[u8])] = &[
        (
            841,
            include_str!(
                "../../../../../tests/py/fixtures/node_configuration/presets/mainnet.json"
            ),
            include_bytes!(
                "../../../../../tests/py/fixtures/node_configuration/presets/mainnet.rlp"
            ),
        ),
        (
            842,
            include_str!(
                "../../../../../tests/py/fixtures/node_configuration/presets/testnet.json"
            ),
            include_bytes!(
                "../../../../../tests/py/fixtures/node_configuration/presets/testnet.rlp"
            ),
        ),
        (
            843,
            include_str!("../../../../../tests/py/fixtures/node_configuration/presets/devnet.json"),
            include_bytes!(
                "../../../../../tests/py/fixtures/node_configuration/presets/devnet.rlp"
            ),
        ),
        (
            7777,
            include_str!(
                "../../../../../tests/py/fixtures/node_configuration/presets/custom-7777.json"
            ),
            include_bytes!(
                "../../../../../tests/py/fixtures/node_configuration/presets/custom-7777.rlp"
            ),
        ),
    ];
    for &(chain, reference, bytes) in PRESETS {
        let reference: Value = serde_json::from_str(reference).unwrap();
        let template = presets::genesis(chain).unwrap();
        let selected = Genesis::decode(&template, chain)
            .unwrap_or_else(|error| panic!("chain {chain}: {error:#}"));
        let actual = selected.canonical_bytes();
        assert_eq!(actual.len(), bytes.len(), "chain {chain} byte length");
        let mismatch = actual
            .iter()
            .zip(bytes)
            .position(|(actual, expected)| actual != expected);
        assert_eq!(mismatch, None, "chain {chain} canonical genesis");
        assert_eq!(
            hex::encode(selected.storage_hash()),
            reference["storage_genesis_hash"],
            "chain {chain}"
        );
        assert_eq!(
            hex::encode(selected.dag_hash()),
            reference["dag_genesis_hash"],
            "chain {chain}"
        );
        assert_eq!(
            selected.validate().is_ok(),
            reference["schedule_valid"],
            "chain {chain}"
        );
        assert!(
            reference["signature_valid"].as_bool().unwrap(),
            "chain {chain}"
        );
        compare_schedule(&selected.forks, &reference["hardforks"]);
        let preset = &template["hardforks"];
        let expected = &reference["hardforks"];
        assert_eq!(
            preset["soleirolia_hf"]["block_num"]
                .as_u64()
                .unwrap_or(u64::MAX),
            integer::<u64>(
                &expected["soleirolia_hf"]["block_num"],
                "Soleirolia activation"
            )
            .unwrap()
        );
        for field in ["block_propagation_min", "block_propagation_max"] {
            assert_eq!(
                integer::<u32>(&preset["cacti_hf"][field], field).unwrap(),
                integer::<u32>(&expected["cacti_hf"][field], field).unwrap()
            );
        }
    }
}

fn compare_schedule(actual: &ForkSchedule, expected: &Value) {
    let schedule = expected;
    let cacti = &schedule["cacti_hf"];
    let cornus = &schedule["cornus_hf"];
    let soleirolia = &schedule["soleirolia_hf"];
    let aspen = &schedule["aspen_hf"];
    let ficus = &schedule["ficus_hf"];
    let magnolia = &schedule["magnolia_hf"];
    let quantities = [
        (actual.fix_redelegate, &schedule["fix_redelegate_block_num"]),
        (actual.fix_claim_all, &schedule["fix_claim_all_block_num"]),
        (actual.phalaenopsis, &schedule["phalaenopsis_hf_block_num"]),
        (actual.magnolia, &magnolia["block_num"]),
        (actual.magnolia_jail_time, &magnolia["jail_time"]),
        (actual.aspen_one, &aspen["block_num_part_one"]),
        (actual.aspen_two, &aspen["block_num_part_two"]),
        (actual.ficus, &ficus["block_num"]),
        (actual.pillar_interval, &ficus["pillar_blocks_interval"]),
        (actual.cornus, &cornus["block_num"]),
        (
            actual.cornus_delegation_locking_period,
            &cornus["delegation_locking_period"],
        ),
        (actual.cornus_dag_gas_limit, &cornus["dag_gas_limit"]),
        (actual.cornus_pbft_gas_limit, &cornus["pbft_gas_limit"]),
        (
            actual.transaction_min_gas_price,
            &soleirolia["trx_min_gas_price"],
        ),
        (actual.transaction_max_gas, &soleirolia["trx_max_gas_limit"]),
        (actual.cacti.activation, &cacti["block_num"]),
        (actual.cacti.lambda_min, &cacti["lambda_min"]),
        (actual.cacti.lambda_max, &cacti["lambda_max"]),
        (actual.cacti.lambda_default, &cacti["lambda_default"]),
        (
            actual.cacti.lambda_change_interval,
            &cacti["lambda_change_interval"],
        ),
        (actual.cacti.lambda_change, &cacti["lambda_change"]),
        (actual.cacti.consensus_delay, &cacti["consensus_delay"]),
        (
            actual.cacti.delegation_locking_period,
            &cacti["delegation_locking_period"],
        ),
        (actual.cacti.jail_time.into(), &cacti["jail_time"]),
    ];
    for (value, reference) in quantities {
        assert_eq!(
            value,
            integer::<u64>(reference, "reference fork quantity").unwrap()
        );
    }
    assert_eq!(
        actual.max_supply,
        amount(&aspen["max_supply"], "max_supply").unwrap()
    );
    assert_eq!(
        actual.generated_rewards,
        amount(&aspen["generated_rewards"], "generated_rewards").unwrap()
    );
    assert_eq!(
        actual.bridge_address,
        field_bytes::<20>(&ficus["bridge_contract_address"], "bridge address").unwrap()
    );
    let frequencies = schedule["rewards_distribution_frequency"]
        .as_object()
        .unwrap();
    let mut boundaries: Vec<_> = frequencies
        .iter()
        .map(|(period, frequency)| (period.parse::<u64>().unwrap(), frequency.as_u64().unwrap()))
        .collect();
    boundaries.sort_unstable();
    assert_eq!(actual.frequencies.len(), boundaries.len());
    let mut previous = 1;
    for (period, frequency) in boundaries {
        if period > 0 {
            assert_eq!(actual.reward_frequency(period - 1), previous);
        }
        assert_eq!(actual.reward_frequency(period), frequency);
        previous = frequency;
    }
    let redelegations: &[_] = schedule["redelegations"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    assert_eq!(actual.redelegations.len(), redelegations.len());
    for (entry, reference) in actual.redelegations.iter().zip(redelegations) {
        assert_eq!(
            entry.validator,
            field_bytes::<20>(&reference["validator"], "validator").unwrap()
        );
        assert_eq!(
            entry.delegator,
            field_bytes::<20>(&reference["delegator"], "delegator").unwrap()
        );
        assert_eq!(
            entry.amount,
            amount(&reference["amount"], "amount").unwrap()
        );
    }
}

#[test]
fn invalid_genesis_signature_is_rejected_before_store_qualification() {
    let mut input = presets::genesis(843).unwrap();
    input["dag_genesis_block"]["sig"] = "00".repeat(65).into();
    let error = Genesis::prepare(Some(input), 841).err().unwrap();
    assert_eq!(
        error.to_string(),
        "PRODUCTION_SELECTED_GENESIS_SIGNATURE_INVALID"
    );
}

#[test]
fn signed_genesis_gas_estimate_matches_cpp_identities() {
    let mut input: Value = serde_json::from_str(QUALIFIED).unwrap();
    input["dag_genesis_block"]["gas_estimation"] = 21000.into();
    let (selected, _) = Genesis::prepare(Some(input), 841).unwrap();
    // Generated by rustaxa_offline_app_test --describe-genesis for this document.
    assert_eq!(
        hex::encode(selected.dag_hash()),
        "86f2e195f05bec06722ac7db565a5acdf2a690b0da5346d35f1e9320ee2bbbef"
    );
    assert_eq!(
        hex::encode(selected.storage_hash()),
        "9d7bbf94a597a86e7658f0c4b84ed0ab8cfa78d031f4fa7623321d3cca24cf69"
    );
}

#[test]
fn genesis_chain_id_must_fit_the_unsigned_32_bit_selector() {
    let mut input: Value = serde_json::from_str(QUALIFIED).unwrap();
    input["chain_id"] = (u64::from(u32::MAX) + 1).into();
    let err = Genesis::prepare(Some(input), 841).err().unwrap();
    assert_eq!(err.to_string(), "out-of-range genesis integer in chain_id");
}

#[test]
fn genesis_lambda_uses_cpp_block_time_width_and_rejects_a_zero_divisor() {
    let mut input: Value = serde_json::from_str(QUALIFIED).unwrap();
    input["pbft"]["lambda_ms"] = (1_u32 << 31).into();
    let (selected, _) = Genesis::prepare(Some(input.clone()), 841).unwrap();
    assert_eq!(selected.dpos.blocks_per_year, 45_051_428);
    assert_eq!(
        hex::encode(selected.storage_hash()),
        "e07bf9d795822d333eb9225c9b1f8c5699e816f4b22c899d0f064dfa71a16459"
    );
    input["pbft"]["lambda_ms"] = ((1_u32 << 31) - 350).into();
    let err = Genesis::prepare(Some(input), 841).err().unwrap();
    assert_eq!(err.to_string(), "pbft.lambda_ms produces a zero block time");
}

#[test]
fn genesis_gas_estimate_accepts_legacy_json_scalars_in_range() {
    for (value, expected) in [
        (Value::Null, 0),
        (false.into(), 0),
        (0.0.into(), 0),
        (true.into(), 1),
        (1.5.into(), 1),
        (u64::MAX.into(), u64::MAX),
    ] {
        assert_eq!(dag_gas_estimation(&value).unwrap(), expected);
    }
    for value in [(-1).into(), (2.0_f64.powi(64)).into(), "1".into()] {
        assert!(dag_gas_estimation(&value).is_err());
    }
}
