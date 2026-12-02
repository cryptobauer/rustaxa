use super::*;

// Exact input contract for this bounded fixture, independent of observed effects.
// Compare complete JSON values: missing/extra keys, types and array lengths
// must match before any owner state or lifecycle is constructed.
const NONBOUNDARY_INPUT_CONTRACT: &str = r#"{
  "schema": 1,
  "synthetic": true,
  "period": 1,
  "parent_period": 0,
  "parent_root_label": "0x1234",
  "block_author": "0x0000000000000000000000000000000000000051",
  "timestamp": 0,
  "gas_limit": 1000000,
  "config": {
"EVMChainConfig": {
  "chainId": 1
},
"GenesisBalances": {
  "0x0000000000000000000000000000000000000032": 2000,
  "0x0000000000000000000000000000000000000042": 3000
},
"DPOS": {
  "EligibilityBalanceThreshold": 100,
  "VoteEligibilityBalanceStep": 10,
  "ValidatorMaximumStake": 1000000,
  "MinimumDeposit": 1,
  "MaxBlockAuthorReward": 10,
  "DagProposersReward": 50,
  "CommissionChangeDelta": 0,
  "CommissionChangeFrequency": 0,
  "DelegationDelay": 0,
  "DelegationLockingPeriod": 0,
  "BlocksPerYear": 10,
  "YieldPercentage": 1,
  "InitialValidators": [
    {
      "Address": "0x0000000000000000000000000000000000000031",
      "Owner": "0x0000000000000000000000000000000000000032",
      "VrfKey": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
      "Commission": 100,
      "Endpoint": "",
      "Description": "",
      "Delegations": {
        "0x0000000000000000000000000000000000000032": 1000
      }
    },
    {
      "Address": "0x0000000000000000000000000000000000000041",
      "Owner": "0x0000000000000000000000000000000000000042",
      "VrfKey": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
      "Commission": 2500,
      "Endpoint": "",
      "Description": "",
      "Delegations": {
        "0x0000000000000000000000000000000000000042": 2000
      }
    }
  ]
},
"Hardforks": {
  "FixRedelegateBlockNum": 18446744073709551615,
  "Redelegations": null,
  "RewardsDistributionFrequency": {
    "0": 2
  },
  "MagnoliaHf": {
    "BlockNum": 0,
    "JailTime": 0
  },
  "PhalaenopsisHfBlockNum": 0,
  "FixClaimAllBlockNum": 0,
  "AspenHf": {
    "BlockNumPartOne": 0,
    "BlockNumPartTwo": 1,
    "MaxSupply": 6000,
    "GeneratedRewards": 0
  },
  "FicusHf": {
    "BlockNum": 0,
    "PillarBlocksInterval": 0,
    "BridgeContractAddress": "0x0000000000000000000000000000000000000000"
  },
  "CornusHf": {
    "BlockNum": 0,
    "DelegationLockingPeriod": 0,
    "DagGasLimit": 0,
    "PbftGasLimit": 0
  },
  "SoleiroliaHf": {
    "BlockNum": 18446744073709551615,
    "TrxMinGasPrice": 0,
    "TrxMaxGasLimit": 0
  },
  "CactiHf": {
    "BlockNum": 18446744073709551615,
    "LambdaMin": 0,
    "LambdaMax": 0,
    "LambdaDefault": 0,
    "LambdaChangeInterval": 0,
    "LambdaChange": 0,
    "BlockPropagationMin": 0,
    "BlockPropagationMax": 0,
    "ConsensusDelay": 0,
    "DelegationLockingPeriod": 0,
    "JailTime": 0
  }
}
  },
  "rewards_fact": {
"period": 1,
"block_author": "0x0000000000000000000000000000000000000051",
"blocks_per_year": 10,
"caller_eligible_vote_count": 0,
"planner_eligible_vote_count": 10,
"transactions": [],
"dag_blocks": [],
"cert_votes": []
  },
  "rust_genesis_accounts_after_delegation": {
"0000000000000000000000000000000000000032": 1000,
"0000000000000000000000000000000000000042": 1000
  },
  "go_setup": "ApplyGenesis, then pinned genesis Cornus DPoS bytecode and op_stack.OpPrecompiles through value-only account/raw collector; no trie/root",
  "synthetic_root_authenticated": false,
  "producer_qualified": false,
  "real_window_gate_closed": false
}"#;

pub(super) fn validate_nonboundary_input(fixture: &Value) -> Result<(), &'static str> {
    let expected: Value = serde_json::from_str(NONBOUNDARY_INPUT_CONTRACT).unwrap();
    if fixture != &expected {
        return Err("synthetic input contract drift");
    }
    Ok(())
}

pub(super) fn nonboundary_input() -> Value {
    let fixture: Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/synthetic_native_transition_input.json"
    )))
    .unwrap();
    validate_nonboundary_input(&fixture).unwrap();
    fixture
}

pub(super) fn with_nonboundary_reward_chain(test: impl FnOnce(&FinalChain)) {
    let fixture = nonboundary_input();
    assert_eq!(
        fixture["config"]["Hardforks"]["RewardsDistributionFrequency"]["0"],
        2
    );
    assert_eq!(
        fixture["config"]["GenesisBalances"],
        serde_json::json!({hex_bytes_with_prefix(DELEGATOR_ONE):2000, hex_bytes_with_prefix(DELEGATOR_TWO):3000})
    );
    let validators = fixture["config"]["DPOS"]["InitialValidators"]
        .as_array()
        .unwrap();
    for (row, (address, owner, stake, commission)) in validators.iter().zip([
        (VALIDATOR_ONE, DELEGATOR_ONE, 1000, 100),
        (VALIDATOR_TWO, DELEGATOR_TWO, 2000, 2500),
    ]) {
        assert_eq!(row["Address"], hex_bytes_with_prefix(address));
        assert_eq!(row["Owner"], hex_bytes_with_prefix(owner));
        assert_eq!(row["Commission"], commission);
        assert_eq!(row["Delegations"][hex_bytes_with_prefix(owner)], stake);
    }
    assert_eq!(validators.len(), 2);
    assert_eq!(fixture["rewards_fact"]["planner_eligible_vote_count"], 10);
    for (field, value) in [
        ("EligibilityBalanceThreshold", 100),
        ("VoteEligibilityBalanceStep", 10),
        ("ValidatorMaximumStake", 1_000_000),
        ("MinimumDeposit", 1),
        ("MaxBlockAuthorReward", 10),
        ("DagProposersReward", 50),
        ("BlocksPerYear", 10),
        ("YieldPercentage", 1),
        ("DelegationDelay", 0),
        ("DelegationLockingPeriod", 0),
    ] {
        assert_eq!(fixture["config"]["DPOS"][field], value);
    }
    let forks = &fixture["config"]["Hardforks"];
    assert_eq!(forks["FixRedelegateBlockNum"], u64::MAX);
    for field in ["MagnoliaHf", "FicusHf", "CornusHf"] {
        assert_eq!(forks[field]["BlockNum"], 0);
    }
    for field in ["CactiHf", "SoleiroliaHf"] {
        assert_eq!(forks[field]["BlockNum"], u64::MAX);
    }
    assert_eq!(
        forks["AspenHf"],
        serde_json::json!({"BlockNumPartOne":0,"BlockNumPartTwo":1,"MaxSupply":6000,"GeneratedRewards":0})
    );
    with_reward_chain_setup(1, FinalChainBlockNumber::MAX, 0, 0, 2, test);
}

pub(super) fn nonboundary_plan(
    chain: &FinalChain,
) -> FinalChainPreparedExternalEvmRewardsStatsPlan {
    let _ = nonboundary_input();
    let plan = chain
        .plan_external_evm_rewards_stats(
            [0x74; 32],
            FinalizedRewardsPeriodFact {
                period: 1,
                block_author: H160::from(MISSING_AUTHOR),
                blocks_per_year: 10,
                dpos_eligible_total_vote_count: 0,
                transactions: Vec::new(),
                dag_blocks: Vec::new(),
                cert_votes: Vec::new(),
            },
        )
        .unwrap();
    assert!(plan.distribution_stats.is_empty());
    assert!(plan.storage_update.cache_current_period);
    assert!(!plan.storage_update.clear_cached_stats);
    assert!(!plan.storage_update.current_block_stats_rlp.is_empty());
    plan
}
