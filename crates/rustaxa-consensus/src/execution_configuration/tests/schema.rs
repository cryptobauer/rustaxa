use super::*;

#[test]
fn execution_configuration_canonical_schema() {
    let (seed, config) = fixture();
    let value = root(&seed, &config).unwrap();
    let expected = expected_root();
    assert_eq!(
        seed.fixed(CorrectionStage::Historical).canonical_bytes(),
        encode(&expected_native())
    );
    assert_eq!(value.canonical_bytes(), expected);
    let mut digest = [0; 32];
    let mut hasher = Keccak::v256();
    hasher.update(&expected);
    hasher.finalize(&mut digest);
    assert_eq!(value.digest(), digest);
    let record = rlp::Rlp::new(value.canonical_bytes());
    assert_eq!(record.item_count().unwrap(), 10);
    assert_eq!(record.at(6).unwrap().item_count().unwrap(), 13);
    assert_eq!(
        record.at(6).unwrap().at(9).unwrap().item_count().unwrap(),
        8
    );
    assert_eq!(
        record.at(6).unwrap().at(10).unwrap().item_count().unwrap(),
        23
    );
    let mut covered = Vec::new();
    macro_rules! native_change {
        ($name:literal,$change:expr) => {{
            let mut changed = seed.clone();
            ($change)(&mut changed);
            let actual = root(&changed, &config);
            match actual {
                Ok(actual) => {
                    assert_ne!(
                        actual.canonical_bytes(),
                        value.canonical_bytes(),
                        "{}",
                        $name
                    );
                    assert_ne!(actual.digest(), value.digest(), "{}", $name);
                }
                Err(ConfigurationUnavailable::Conflict(_)) => {}
                Err(other) => panic!("{other:?}"),
            }
            covered.push($name);
        }};
    }
    native_change!(
        "dpos.eligibility_balance_threshold",
        |v: &mut NativeConfigurationSeed| v.input.dpos.eligibility_balance_threshold = amount(99)
    );
    native_change!(
        "dpos.vote_eligibility_balance_step",
        |v: &mut NativeConfigurationSeed| v.input.dpos.vote_eligibility_balance_step = amount(99)
    );
    native_change!(
        "dpos.validator_maximum_stake",
        |v: &mut NativeConfigurationSeed| v.input.dpos.validator_maximum_stake = amount(99)
    );
    native_change!("dpos.minimum_deposit", |v: &mut NativeConfigurationSeed| {
        v.input.dpos.minimum_deposit = amount(99)
    });
    native_change!(
        "dpos.commission_change_delta",
        |v: &mut NativeConfigurationSeed| v.input.dpos.commission_change_delta = 99
    );
    native_change!(
        "dpos.commission_change_frequency",
        |v: &mut NativeConfigurationSeed| v.input.dpos.commission_change_frequency = 99
    );
    native_change!(
        "dpos.delegation_delay",
        |v: &mut NativeConfigurationSeed| v.input.dpos.delegation_delay = 99
    );
    native_change!(
        "dpos.dag_vdf_sortition_total_vote_count_until_period",
        |v: &mut NativeConfigurationSeed| v
            .input
            .dpos
            .dag_vdf_sortition_total_vote_count_until_period =
            99.into()
    );
    native_change!(
        "rewards.committee_size",
        |v: &mut NativeConfigurationSeed| v.rewards.committee_size = 99
    );
    native_change!(
        "rewards.magnolia_period",
        |v: &mut NativeConfigurationSeed| v.rewards.magnolia_period = 99.into()
    );
    native_change!(
        "rewards.phalaenopsis_period",
        |v: &mut NativeConfigurationSeed| v.rewards.phalaenopsis_period = 99.into()
    );
    native_change!(
        "rewards.aspen_part_one_period",
        |v: &mut NativeConfigurationSeed| v.rewards.aspen_part_one_period = 99.into()
    );
    native_change!(
        "rewards.fix_claim_all_block_num",
        |v: &mut NativeConfigurationSeed| v.rewards.fix_claim_all_block_num = 99.into()
    );
    native_change!(
        "rewards.fix_redelegate_block_num",
        |v: &mut NativeConfigurationSeed| v.rewards.fix_redelegate_block_num = 99.into()
    );
    native_change!(
        "rewards.aspen_part_two_period",
        |v: &mut NativeConfigurationSeed| v.rewards.aspen_part_two_period = 99.into()
    );
    native_change!(
        "rewards.redelegations",
        |v: &mut NativeConfigurationSeed| v.rewards.redelegations = vec![]
    );
    native_change!(
        "rewards.max_block_author_reward_percent",
        |v: &mut NativeConfigurationSeed| v.rewards.max_block_author_reward_percent = 99
    );
    native_change!(
        "rewards.dag_proposers_reward_percent",
        |v: &mut NativeConfigurationSeed| v.rewards.dag_proposers_reward_percent = 99
    );
    native_change!(
        "rewards.yield_percentage",
        |v: &mut NativeConfigurationSeed| v.rewards.yield_percentage = 99
    );
    native_change!(
        "rewards.dpos_blocks_per_year",
        |v: &mut NativeConfigurationSeed| v.rewards.dpos_blocks_per_year = 99
    );
    native_change!(
        "rewards.dpos_delegation_locking_period",
        |v: &mut NativeConfigurationSeed| v.rewards.dpos_delegation_locking_period = 99
    );
    native_change!(
        "rewards.cornus_period",
        |v: &mut NativeConfigurationSeed| v.rewards.cornus_period = 99.into()
    );
    native_change!(
        "rewards.cornus_delegation_locking_period",
        |v: &mut NativeConfigurationSeed| v.rewards.cornus_delegation_locking_period = 99
    );
    native_change!(
        "rewards.genesis_balance_sum",
        |v: &mut NativeConfigurationSeed| v.rewards.genesis_balance_sum = None
    );
    native_change!(
        "rewards.aspen_max_supply",
        |v: &mut NativeConfigurationSeed| v.rewards.aspen_max_supply = amount(99)
    );
    native_change!(
        "rewards.aspen_generated_rewards",
        |v: &mut NativeConfigurationSeed| v.rewards.aspen_generated_rewards = amount(99)
    );
    native_change!("rewards.cacti_period", |v: &mut NativeConfigurationSeed| {
        v.rewards.cacti_period = 99.into()
    });
    native_change!(
        "rewards.cacti_delegation_locking_period",
        |v: &mut NativeConfigurationSeed| v.rewards.cacti_delegation_locking_period = 99
    );
    native_change!(
        "rewards.magnolia_jail_time",
        |v: &mut NativeConfigurationSeed| v.rewards.magnolia_jail_time = 99
    );
    native_change!(
        "rewards.cacti_jail_time",
        |v: &mut NativeConfigurationSeed| v.rewards.cacti_jail_time = 99
    );
    native_change!(
        "rewards.rewards_distribution_frequency",
        |v: &mut NativeConfigurationSeed| v.rewards.rewards_distribution_frequency = vec![]
    );
    native_change!("block_gas_limit", |v: &mut NativeConfigurationSeed| {
        v.input.block_gas_limit = 99.into();
    });
    native_change!("genesis_timestamp", |v: &mut NativeConfigurationSeed| {
        v.input.genesis_timestamp = 99;
    });
    native_change!("genesis_root", |v: &mut NativeConfigurationSeed| {
        v.input.genesis_root = H256([99; 32]);
    });
    native_change!("enforce", |v: &mut NativeConfigurationSeed| {
        v.input.enforce = false;
    });
    native_change!("ficus", |v: &mut NativeConfigurationSeed| {
        v.input.ficus = 99.into();
    });
    native_change!("original_sum", |v: &mut NativeConfigurationSeed| {
        v.input.original_sum = None;
    });
    native_change!("original_sum_value", |v: &mut NativeConfigurationSeed| {
        v.input.original_sum = Some(amount(99));
    });
    native_change!("accounts", |v: &mut NativeConfigurationSeed| {
        v.input.accounts.clear();
    });
    native_change!("account_address", |v: &mut NativeConfigurationSeed| {
        v.input.accounts[0].0 = [99; 20];
    });
    native_change!("account_balance", |v: &mut NativeConfigurationSeed| {
        v.input.accounts[0].1 = vec![99];
    });
    native_change!("validators", |v: &mut NativeConfigurationSeed| {
        v.input.validators.clear();
    });
    native_change!("validator_address", |v: &mut NativeConfigurationSeed| {
        v.input.validators[0].address = [99; 20];
    });
    native_change!("validator_vrf", |v: &mut NativeConfigurationSeed| {
        v.input.validators[0].vrf_key = [99; 32];
    });
    native_change!("validator_stake", |v: &mut NativeConfigurationSeed| {
        v.input.validators[0].total_stake = vec![99];
    });
    native_change!("delegations", |v: &mut NativeConfigurationSeed| {
        v.input.validators[0].delegations.clear();
    });
    native_change!("delegator", |v: &mut NativeConfigurationSeed| {
        v.input.validators[0].delegations[0].0 = [99; 20];
    });
    native_change!("delegated_stake", |v: &mut NativeConfigurationSeed| {
        v.input.validators[0].delegations[0].1 = vec![99];
    });
    native_change!("owner", |v: &mut NativeConfigurationSeed| {
        v.input.validators[0].metadata.owner = [99; 20];
    });
    native_change!("commission", |v: &mut NativeConfigurationSeed| {
        v.input.validators[0].metadata.commission = 99;
    });
    native_change!("description", |v: &mut NativeConfigurationSeed| {
        v.input.validators[0].metadata.description = "changed".into();
    });
    native_change!("endpoint", |v: &mut NativeConfigurationSeed| {
        v.input.validators[0].metadata.endpoint = "changed".into();
    });
    native_change!(
        "redelegation_validator",
        |v: &mut NativeConfigurationSeed| {
            v.rewards.redelegations[0].validator = [99; 20];
        }
    );
    native_change!(
        "redelegation_delegator",
        |v: &mut NativeConfigurationSeed| {
            v.rewards.redelegations[0].delegator = [99; 20];
        }
    );
    native_change!("redelegation_amount", |v: &mut NativeConfigurationSeed| {
        v.rewards.redelegations[0].amount = amount(99);
    });
    native_change!("frequency_period", |v: &mut NativeConfigurationSeed| {
        v.rewards.rewards_distribution_frequency[0].0 = 99.into();
    });
    native_change!("frequency_value", |v: &mut NativeConfigurationSeed| {
        v.rewards.rewards_distribution_frequency[0].1 = 99;
    });
    native_change!("effective_sum_value", |v: &mut NativeConfigurationSeed| {
        v.rewards.genesis_balance_sum = Some(amount(99));
    });
    assert_eq!(covered.len(), 58);
    macro_rules! root_change {
        ($name:literal,$change:expr,$conflict:expr) => {{
            let mut changed = config.clone();
            ($change)(&mut changed);
            let actual = root(&seed, &changed);
            if let Some(field) = $conflict {
                assert_eq!(actual, Err(ConfigurationUnavailable::Conflict(field)));
            } else {
                let actual = actual.unwrap();
                assert_ne!(
                    actual.canonical_bytes(),
                    value.canonical_bytes(),
                    "{}",
                    $name
                );
                assert_ne!(actual.digest(), value.digest(), "{}", $name);
            }
        }};
    }
    root_change!(
        "chain_id",
        |v: &mut ConsensusApplicationConfig| {
            v.pbft.network_identity.chain_id = 99;
        },
        Some("chain_id")
    );
    root_change!(
        "full_genesis",
        |v: &mut ConsensusApplicationConfig| {
            v.pbft.network_identity.genesis_hash = [99; 32];
        },
        Some("full_genesis")
    );
    root_change!(
        "dag_genesis",
        |v: &mut ConsensusApplicationConfig| {
            v.dag_transaction.dag.genesis_hash = H256([99; 32]);
        },
        None::<&str>
    );
    root_change!(
        "max_levels",
        |v: &mut ConsensusApplicationConfig| {
            v.dag_transaction.dag.max_levels_per_period = 99;
        },
        None::<&str>
    );
    root_change!(
        "genesis_lambda",
        |v: &mut ConsensusApplicationConfig| {
            v.pbft.genesis_lambda_ms = 99;
        },
        None::<&str>
    );
    root_change!(
        "cacti",
        |v: &mut ConsensusApplicationConfig| {
            v.pbft.cacti_block = 99;
        },
        Some("cacti_period")
    );
    root_change!(
        "lambda_min",
        |v: &mut ConsensusApplicationConfig| {
            v.pbft.process_synced_policy.lambda_min_ms = 99;
        },
        None::<&str>
    );
    root_change!(
        "lambda_max",
        |v: &mut ConsensusApplicationConfig| {
            v.pbft.cacti_lambda_max_ms = 99;
        },
        None::<&str>
    );
    root_change!(
        "lambda_default",
        |v: &mut ConsensusApplicationConfig| {
            v.pbft.cacti_lambda_default_ms = 99;
        },
        None::<&str>
    );
    root_change!(
        "lambda_interval",
        |v: &mut ConsensusApplicationConfig| {
            v.pbft.process_synced_policy.lambda_change_interval = 99;
        },
        None::<&str>
    );
    root_change!(
        "lambda_change",
        |v: &mut ConsensusApplicationConfig| {
            v.pbft.process_synced_policy.lambda_change_ms = 99;
        },
        None::<&str>
    );
    root_change!(
        "consensus_delay",
        |v: &mut ConsensusApplicationConfig| {
            v.pbft.process_synced_policy.consensus_delay_ms = 99;
        },
        None::<&str>
    );
    root_change!(
        "blocks_per_year",
        |v: &mut ConsensusApplicationConfig| {
            v.pbft.process_synced_policy.dpos_blocks_per_year = 99;
        },
        Some("dpos_blocks_per_year")
    );
    root_change!(
        "pillar_interval",
        |v: &mut ConsensusApplicationConfig| {
            v.pbft.pillar_blocks_interval = 99;
        },
        None::<&str>
    );
    root_change!(
        "default_gas",
        |v: &mut ConsensusApplicationConfig| {
            v.pbft.default_pbft_gas_limit = 99;
        },
        Some("proposer_default_pbft_gas_limit")
    );
    root_change!(
        "cornus_period",
        |v: &mut ConsensusApplicationConfig| {
            v.pbft.cornus_activation_period = 99;
        },
        Some("cornus_period")
    );
    root_change!(
        "cornus_gas",
        |v: &mut ConsensusApplicationConfig| {
            v.pbft.cornus_pbft_gas_limit = 99;
        },
        Some("proposer_cornus_pbft_gas_limit")
    );
    root_change!(
        "magnolia",
        |v: &mut ConsensusApplicationConfig| {
            v.pbft.magnolia_activation_period = 99;
        },
        Some("magnolia_period")
    );
    root_change!(
        "committee",
        |v: &mut ConsensusApplicationConfig| {
            v.pbft.committee_size = 99;
        },
        Some("committee_size")
    );
    root_change!(
        "ficus",
        |v: &mut ConsensusApplicationConfig| {
            v.pbft.ficus_activation_period = 99;
        },
        Some("ficus_period")
    );
    root_change!(
        "synced_chain",
        |v: &mut ConsensusApplicationConfig| {
            v.pbft.process_synced_policy.chain_id = 99;
        },
        Some("chain_id")
    );
    root_change!(
        "proposer_default",
        |v: &mut ConsensusApplicationConfig| {
            v.dag_proposer.default_pbft_gas_limit = 99;
        },
        Some("proposer_default_pbft_gas_limit")
    );
    root_change!(
        "proposer_cornus",
        |v: &mut ConsensusApplicationConfig| {
            v.dag_proposer.cornus_activation_period = 99;
        },
        Some("proposer_cornus_period")
    );
    root_change!(
        "proposer_cornus_gas",
        |v: &mut ConsensusApplicationConfig| {
            v.dag_proposer.cornus_pbft_gas_limit = 99;
        },
        Some("proposer_cornus_pbft_gas_limit")
    );
    let native = seed.fixed(CorrectionStage::Historical);
    let changed =
        ExecutionConfiguration::compose(H256([10; 32]), &native, &config, [99; 20]).unwrap();
    assert_ne!(changed.digest(), value.digest());
    let mut changed = config.clone();
    changed.pbft.network_identity.genesis_hash = [99; 32];
    let full =
        ExecutionConfiguration::compose(H256([99; 32]), &native, &changed, [17; 20]).unwrap();
    assert_ne!(full.digest(), value.digest());
    changed = config.clone();
    changed.pbft.network_identity.chain_id = 99;
    changed.pbft.process_synced_policy.chain_id = 99;
    assert_ne!(root(&seed, &changed).unwrap().digest(), value.digest());
    let mut policies = Vec::new();
    for (tag, stage) in [
        CorrectionStage::Historical,
        CorrectionStage::TransientRollback,
        CorrectionStage::SingleSelfDestructRefund,
        CorrectionStage::CheckedReturnDataCopy,
        CorrectionStage::BoundedFalconAbi,
        CorrectionStage::SlashingHardError,
    ]
    .into_iter()
    .enumerate()
    {
        let native = seed.fixed(stage);
        let policy = rlp::Rlp::new(native.canonical_bytes()).at(12).unwrap();
        assert_eq!(policy.item_count().unwrap(), 2);
        assert_eq!(policy.at(0).unwrap().data().unwrap(), &[0]);
        assert_eq!(policy.at(1).unwrap().data().unwrap(), &[tag as u8]);
        policies.push(
            ExecutionConfiguration::compose(H256([10; 32]), &native, &config, [17; 20]).unwrap(),
        );
    }
    for activation in [None, Some(0.into()), Some(1.into()), Some(u64::MAX.into())] {
        let native = seed.activation(activation);
        let policy = rlp::Rlp::new(native.canonical_bytes()).at(12).unwrap();
        assert_eq!(policy.at(0).unwrap().data().unwrap(), &[1]);
        let payload = policy.at(1).unwrap();
        assert_eq!(
            payload.item_count().unwrap(),
            usize::from(activation.is_some())
        );
        if let Some(period) = activation {
            assert_eq!(
                payload.at(0).unwrap().data().unwrap(),
                period.as_u64().to_be_bytes()
            );
        }
        policies.push(
            ExecutionConfiguration::compose(H256([10; 32]), &native, &config, [17; 20]).unwrap(),
        );
    }
    for (index, policy) in policies.iter().enumerate() {
        for other in &policies[index + 1..] {
            assert_ne!(policy.canonical_bytes(), other.canonical_bytes());
            assert_ne!(policy.digest(), other.digest());
        }
    }
}
