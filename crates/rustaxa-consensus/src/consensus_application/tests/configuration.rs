use super::*;

type ConfigurationRows = Vec<(String, Vec<(Vec<u8>, Vec<u8>)>)>;
fn execution_configuration_rows(storage: &Storage) -> Result<ConfigurationRows> {
    rustaxa_storage::Column::all()
        .iter()
        .copied()
        .map(|column| {
            let rows = storage
                .iter(column)
                .map(|row| {
                    let (key, value) = row?;
                    Ok((key.to_vec(), value.to_vec()))
                })
                .collect::<Result<Vec<_>>>()?;
            Ok((column.name().to_owned(), rows))
        })
        .collect()
}
fn execution_configuration_reopen_rows(path: &std::path::Path) -> Result<ConfigurationRows> {
    let mut config = Config::new(path.to_path_buf());
    config.create_if_missing = false;
    config.create_missing_column_families = false;
    let storage = Storage::new(config)?;
    execution_configuration_rows(&storage)
}
fn execution_configuration_finish(
    root: ConsensusApplication,
    path: std::path::PathBuf,
) -> Result<()> {
    let rows = execution_configuration_rows(&root.storage)?;
    drop(root);
    assert_eq!(execution_configuration_reopen_rows(&path)?, rows);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn execution_configuration_retains_default_normalization() -> Result<()> {
    for original in [None, Some(0_u64), Some(12)] {
        let path = temp_path("execution-configuration-normalization");
        let mut input = execution_configuration_bootstrap(path.clone());
        input.final_chain.genesis_accounts = vec![GenesisAccount {
            address: [0x11; 20],
            balance: rustaxa_types::FinalChainAccountBalance::new_account(U256::from(9)),
        }];
        input.final_chain.genesis_validators = vec![GenesisValidator {
            address: [0x31; 20],
            vrf_key: [0x22; 32],
            total_stake: U256::from(3).to_big_endian().to_vec(),
            delegations: vec![],
            metadata: rustaxa_types::GenesisValidatorMetadata::default(),
        }];
        input.final_chain.rewards.genesis_balance_sum = original.map(|x| U256::from(x).into());
        let root = input.bootstrap()?;
        let native = root.final_chain.native_execution_configuration();
        assert_eq!(
            native.original_genesis_balance_sum().map(|x| x.into_u256()),
            original.map(U256::from)
        );
        assert_eq!(
            native.rewards().genesis_balance_sum.unwrap().into_u256(),
            U256::from(original.unwrap_or(12))
        );
        assert_eq!(
            U256::from_big_endian(&root.final_chain.dpos_total_amount_delegated(0.into())?),
            U256::from(3)
        );
        let native_rlp = Rlp::new(native.canonical_bytes());
        assert_eq!(native_rlp.at(7)?.item_count()?, 1);
        assert_eq!(native_rlp.at(7)?.at(0)?.at(1)?.data()?, &[9]);
        assert_eq!(native_rlp.at(8)?.at(0)?.at(3)?.item_count()?, 0);
        assert_eq!(native_rlp.at(8)?.at(0)?.at(2)?.data()?.len(), 32);
        assert!(root.execution_configuration().is_ok());
        execution_configuration_finish(root, path)?;
    }
    let path = temp_path("execution-configuration-disabled-aspen-overflow");
    let mut input = execution_configuration_bootstrap(path.clone());
    input.final_chain.genesis_accounts = vec![
        GenesisAccount {
            address: [0x11; 20],
            balance: rustaxa_types::FinalChainAccountBalance::new_account(U256::MAX),
        },
        GenesisAccount {
            address: [0x12; 20],
            balance: rustaxa_types::FinalChainAccountBalance::new_account(U256::one()),
        },
    ];
    let root = input.bootstrap()?;
    let native = root.final_chain.native_execution_configuration();
    assert_eq!(native.original_genesis_balance_sum(), None);
    assert_eq!(native.rewards().genesis_balance_sum, None);
    let encoded = Rlp::new(native.canonical_bytes());
    assert_eq!(encoded.at(10)?.at(15)?.item_count()?, 0);
    assert_eq!(encoded.at(11)?.item_count()?, 0);
    assert!(root.execution_configuration().is_ok());
    execution_configuration_finish(root, path)?;

    let path = temp_path("execution-configuration-disabled-ficus");
    let mut input = execution_configuration_bootstrap(path.clone());
    input.consensus.pbft.ficus_activation_period = u64::MAX;
    input.consensus.pbft.pillar_blocks_interval = 0;
    let root = input.bootstrap()?;
    let bytes = root.execution_configuration().unwrap().canonical_bytes();
    assert_eq!(Rlp::new(bytes).at(7)?.at(1)?.data()?, &0_u64.to_be_bytes());
    assert_eq!(
        root.final_chain
            .native_execution_configuration()
            .ficus_period(),
        FinalChainBlockNumber::MAX
    );
    execution_configuration_finish(root, path)
}

#[test]
fn execution_configuration_uses_actual_bootstrap_inputs() -> Result<()> {
    let path = temp_path("execution-configuration-actual-root");
    let mut input = execution_configuration_bootstrap(path.clone());
    input.final_chain.block_gas_limit = 900_000.into();
    input.final_chain.bridge_contract_address = [0x42; 20];
    let chain_id = input.consensus.pbft.network_identity.chain_id;
    let root = input.bootstrap()?;
    let before = execution_configuration_rows(&root.storage)?;
    let record = root.execution_configuration().unwrap();
    let encoded = record.canonical_bytes().to_vec();
    let parsed = Rlp::new(&encoded);
    assert_eq!(parsed.item_count()?, 10);
    assert_eq!(parsed.at(0)?.data()?, b"rustaxa-execution-configuration");
    assert_eq!(parsed.at(2)?.data()?, &chain_id.to_be_bytes());
    assert_eq!(
        parsed.at(3)?.data()?,
        root.storage.metadata().genesis_hash()?.unwrap()
    );
    assert_eq!(parsed.at(4)?.data()?, &[2; 32]);
    let native = root.final_chain.native_execution_configuration();
    assert_eq!(parsed.at(6)?.as_raw(), native.canonical_bytes());
    assert_eq!(
        parsed.at(6)?.at(2)?.data()?,
        &root
            .final_chain
            .pbft_execution_block_gas_limit()
            .as_u64()
            .to_be_bytes()
    );
    assert_eq!(parsed.at(7)?.at(0)?.data()?, &[0x42; 20]);
    assert_eq!(parsed.at(7)?.at(2)?.data()?, &10_000_000_u64.to_be_bytes());
    let actual_digest = record.digest();
    let mut caller_copy = record.canonical_bytes().to_vec();
    caller_copy[0] ^= 1;
    let mut caller_digest = actual_digest;
    caller_digest[0] ^= 1;
    assert_ne!(caller_copy, record.canonical_bytes());
    assert_ne!(
        caller_digest,
        root.execution_configuration().unwrap().digest()
    );
    assert_eq!(
        root.execution_configuration().unwrap().canonical_bytes(),
        encoded
    );
    assert_eq!(execution_configuration_rows(&root.storage)?, before);
    execution_configuration_finish(root, path)
}

#[test]
fn execution_configuration_refuses_conflicting_siblings() -> Result<()> {
    use crate::ConfigurationUnavailable::Conflict;
    type Change = fn(&mut ConsensusApplicationBootstrap);
    let cases: [(&str, Change); 10] = [
        ("chain_id", |v| {
            v.consensus.pbft.network_identity.chain_id ^= 1
        }),
        ("full_genesis", |v| {
            v.consensus.pbft.network_identity.genesis_hash[0] ^= 1
        }),
        ("magnolia_period", |v| {
            v.final_chain.rewards.magnolia_period = 1.into()
        }),
        ("cacti_period", |v| v.consensus.pbft.cacti_block += 1),
        ("cornus_period", |v| {
            v.final_chain.rewards.cornus_period = 1.into()
        }),
        ("committee_size", |v| v.consensus.pbft.committee_size += 1),
        ("dpos_blocks_per_year", |v| {
            v.consensus.pbft.process_synced_policy.dpos_blocks_per_year += 1
        }),
        ("proposer_default_pbft_gas_limit", |v| {
            v.consensus.dag_proposer.default_pbft_gas_limit += 1
        }),
        ("proposer_cornus_period", |v| {
            v.consensus.dag_proposer.cornus_activation_period -= 1
        }),
        ("proposer_cornus_pbft_gas_limit", |v| {
            v.consensus.dag_proposer.cornus_pbft_gas_limit += 1
        }),
    ];
    for (field, change) in cases {
        let path = temp_path("execution-configuration-conflict");
        let mut input = execution_configuration_bootstrap(path.clone());
        change(&mut input);
        let root = input.bootstrap()?;
        assert!(
            matches!(root.execution_configuration(), Err(Conflict(found)) if *found == field),
            "{field}"
        );
        assert_eq!(root.final_chain.last_block_number_typed()?.as_u64(), 0);
        assert_eq!(root.dag_transaction.transaction_count()?, 0);
        execution_configuration_finish(root, path)?;
    }
    let path = temp_path("execution-configuration-extra-conflicts");
    let input = execution_configuration_bootstrap(path.clone());
    let mut config = input.consensus.clone();
    let root = input.bootstrap()?;
    let rows = execution_configuration_rows(&root.storage)?;
    config.pbft.ficus_activation_period = 1;
    assert!(matches!(
        crate::ExecutionConfiguration::capture(
            &root.storage,
            H256::repeat_byte(1),
            &root.final_chain,
            &config,
            [0; 20]
        ),
        Err(Conflict("ficus_period"))
    ));
    config.pbft.ficus_activation_period = 0;
    config.pbft.committee_size = u64::from(u32::MAX) + 1;
    assert!(matches!(
        crate::ExecutionConfiguration::capture(
            &root.storage,
            H256::repeat_byte(1),
            &root.final_chain,
            &config,
            [0; 20]
        ),
        Err(Conflict("committee_size"))
    ));
    config.pbft.committee_size = 1;
    assert!(matches!(
        crate::ExecutionConfiguration::capture(
            &root.storage,
            H256::repeat_byte(2),
            &root.final_chain,
            &config,
            [0; 20]
        ),
        Err(Conflict("full_genesis"))
    ));
    assert_eq!(execution_configuration_rows(&root.storage)?, rows);
    execution_configuration_finish(root, path)
}

#[test]
fn execution_configuration_policy_is_immutable_and_current() -> Result<()> {
    use rustaxa_types::evm_correction::CorrectionStage as Stage;
    let path = temp_path("execution-configuration-policy");
    let input = execution_configuration_bootstrap(path.clone());
    let storage = Arc::new(Storage::new(Config::new(path.clone()))?);
    let mut chain = FinalChain::new_with_rewards_config_and_ficus_activation(
        storage.clone(),
        input.final_chain.block_gas_limit,
        input.final_chain.genesis_timestamp,
        crate::FinalChainGenesisAllocation {
            accounts: input.final_chain.genesis_accounts,
            validators: input.final_chain.genesis_validators,
        },
        input.final_chain.genesis_dpos,
        input.final_chain.rewards,
        input.consensus.pbft.ficus_activation_period.into(),
    )?;
    let before = execution_configuration_rows(&storage)?;
    for (tag, stage) in [
        (0_u8, Stage::Historical),
        (1, Stage::TransientRollback),
        (2, Stage::SingleSelfDestructRefund),
        (3, Stage::CheckedReturnDataCopy),
        (4, Stage::BoundedFalconAbi),
        (5, Stage::SlashingHardError),
    ] {
        chain = chain.with_correction_stage(stage);
        let native = chain.native_execution_configuration();
        let policy = Rlp::new(native.canonical_bytes()).at(12)?;
        assert_eq!(policy.at(0)?.data()?, &[0]);
        assert_eq!(policy.at(1)?.data()?, &[tag]);
    }
    let old_record = chain.native_execution_configuration();
    let old_bytes = old_record.canonical_bytes().to_vec();
    for boundary in [None, Some(0), Some(1), Some(u64::MAX)] {
        chain = chain.with_correction_activation(boundary.map(FinalChainBlockNumber::new));
        let native = chain.native_execution_configuration();
        let policy = Rlp::new(native.canonical_bytes()).at(12)?;
        assert_eq!(policy.at(0)?.data()?, &[1]);
        assert_eq!(policy.at(1)?.item_count()?, usize::from(boundary.is_some()));
        if let Some(boundary) = boundary {
            assert_eq!(policy.at(1)?.at(0)?.data()?, &boundary.to_be_bytes());
        }
        assert_ne!(native.canonical_bytes(), old_bytes);
        assert_eq!(old_record.canonical_bytes(), old_bytes);
    }
    assert_eq!(execution_configuration_rows(&storage)?, before);
    drop(chain);
    drop(storage);
    assert_eq!(execution_configuration_reopen_rows(&path)?, before);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn execution_configuration_restart_is_stable_without_state_authority() -> Result<()> {
    let path = temp_path("execution-configuration-restart");
    let root = execution_configuration_bootstrap(path.clone()).bootstrap()?;
    let bytes = root
        .execution_configuration()
        .unwrap()
        .canonical_bytes()
        .to_vec();
    let digest = root.execution_configuration().unwrap().digest();
    let rows = execution_configuration_rows(&root.storage)?;
    drop(root);
    assert_eq!(execution_configuration_reopen_rows(&path)?, rows);
    let mut input = execution_configuration_bootstrap(path.clone());
    input.final_chain.state_api_committed_period = 1;
    input.final_chain.state_api_committed_root = H256::repeat_byte(9);
    input.consensus.polling_interval_ms += 1;
    let root = input.bootstrap()?;
    assert_eq!(
        root.execution_configuration().unwrap().canonical_bytes(),
        bytes
    );
    assert_eq!(root.execution_configuration().unwrap().digest(), digest);
    assert_eq!(root.final_chain.last_block_number_typed()?.as_u64(), 0);
    assert_eq!(execution_configuration_rows(&root.storage)?, rows);
    drop(root);
    assert_eq!(execution_configuration_reopen_rows(&path)?, rows);
    let mut input = execution_configuration_bootstrap(path.clone());
    input.final_chain.bridge_contract_address = [0x51; 20];
    let root = input.bootstrap()?;
    assert_ne!(
        root.execution_configuration().unwrap().canonical_bytes(),
        bytes
    );
    assert_ne!(root.execution_configuration().unwrap().digest(), digest);
    assert_eq!(execution_configuration_rows(&root.storage)?, rows);
    execution_configuration_finish(root, path)
}
