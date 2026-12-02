use super::*;

#[test]
fn pre_magnolia_constructor_requires_actual_delayed_authority_except_live_trace() {
    let path = temp_db_path("premag-constructor-delayed-authority");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        1_000_000.into(),
        0,
        Vec::new(),
        Vec::new(),
        GenesisDposConfig {
            delegation_delay: 2,
            ..Default::default()
        },
        FinalChainRewardsConfig {
            magnolia_period: 7.into(),
            cornus_period: FinalChainBlockNumber::MAX,
            ..Default::default()
        },
    )
    .unwrap();
    let key = SigningKey::from_slice(&[1; 32]).unwrap();
    chain
        .finalize_block(signed_pbft_block(&key, 1, 1), Vec::new(), Vec::new())
        .unwrap();
    assert!(chain.begin_native_simulation(1.into()).is_ok());
    assert!(chain.begin_native_session(2.into(), 1.into()).is_ok());
    let original = chain
        .dpos_snapshots
        .lock()
        .unwrap()
        .get(&FinalChainBlockNumber::GENESIS)
        .unwrap()
        .clone();
    chain
        .dpos_snapshots
        .lock()
        .unwrap()
        .get_mut(&FinalChainBlockNumber::GENESIS)
        .unwrap()
        .validator_row_authority = ValidatorRowAuthority::CompatibilityOnly;
    assert!(matches!(
        chain.begin_native_simulation(1.into()),
        Err(native_session::FinalChainNativeSessionError::PreMagnoliaUnsupported)
    ));
    assert!(matches!(
        chain.begin_native_session(2.into(), 1.into()),
        Err(native_session::FinalChainNativeSessionError::PreMagnoliaUnsupported)
    ));
    // Go TraceRunner's logical delayed readers physically use the bound
    // live parent plus private prefix, not the unrelated delayed CF1.
    assert!(chain.begin_native_trace(1.into(), 2.into()).is_ok());
    chain
        .dpos_snapshots
        .lock()
        .unwrap()
        .insert(FinalChainBlockNumber::GENESIS, original);
    let head = chain
        .dpos_snapshots
        .lock()
        .unwrap()
        .get(&FinalChainBlockNumber::new(1))
        .unwrap()
        .clone();
    chain
        .dpos_snapshots
        .lock()
        .unwrap()
        .get_mut(&FinalChainBlockNumber::new(1))
        .unwrap()
        .validator_row_authority = ValidatorRowAuthority::CompatibilityOnly;
    assert!(matches!(
        chain.begin_native_trace(1.into(), 2.into()),
        Err(native_session::FinalChainNativeSessionError::PreMagnoliaUnsupported)
    ));
    assert!(matches!(
        chain.begin_native_simulation(1.into()),
        Err(native_session::FinalChainNativeSessionError::PreMagnoliaUnsupported)
    ));
    assert!(matches!(
        chain.begin_native_session(2.into(), 1.into()),
        Err(native_session::FinalChainNativeSessionError::PreMagnoliaUnsupported)
    ));
    chain
        .dpos_snapshots
        .lock()
        .unwrap()
        .insert(FinalChainBlockNumber::new(1), head);
    assert!(chain.begin_native_trace(1.into(), 2.into()).is_ok());
    assert!(chain.begin_native_simulation(1.into()).is_ok());
    assert!(chain.begin_native_session(2.into(), 1.into()).is_ok());
    assert_eq!(
        chain.last_block_number_typed().unwrap(),
        FinalChainBlockNumber::new(1)
    );
    drop(chain);
    drop(storage);
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn pre_magnolia_constructor_preserves_origin_specific_old_compatibility_unions() {
    for (name, magnolia, cornus, cacti, aspen_two, normal, trace) in [
        ("magnolia", 0, u64::MAX, u64::MAX, u64::MAX, true, true),
        ("cornus", 7, 0, u64::MAX, u64::MAX, true, false),
        ("cacti-aspen", 7, u64::MAX, 0, 0, false, true),
        ("unsupported", 7, u64::MAX, u64::MAX, u64::MAX, false, false),
    ] {
        let path = temp_db_path(&format!("premag-old-union-{name}"));
        let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
        let chain = FinalChain::new_with_rewards_config(
            storage.clone(),
            1_000_000.into(),
            0,
            Vec::new(),
            Vec::new(),
            GenesisDposConfig::default(),
            FinalChainRewardsConfig {
                magnolia_period: magnolia.into(),
                cornus_period: cornus.into(),
                cacti_period: cacti.into(),
                aspen_part_two_period: aspen_two.into(),
                ..Default::default()
            },
        )
        .unwrap();
        chain
            .dpos_snapshots
            .lock()
            .unwrap()
            .get_mut(&FinalChainBlockNumber::GENESIS)
            .unwrap()
            .validator_row_authority = ValidatorRowAuthority::CompatibilityOnly;
        let simulation = chain.begin_native_simulation(FinalChainBlockNumber::GENESIS);
        let pending = chain.begin_native_session(1.into(), FinalChainBlockNumber::GENESIS);
        let traced = chain.begin_native_trace(FinalChainBlockNumber::GENESIS, 1.into());
        if normal {
            assert!(simulation.is_ok(), "{name} simulation");
            assert!(pending.is_ok(), "{name} pending");
        } else {
            assert!(
                matches!(
                    simulation,
                    Err(native_session::FinalChainNativeSessionError::PreMagnoliaUnsupported)
                ),
                "{name} simulation rejection"
            );
            assert!(
                matches!(
                    pending,
                    Err(native_session::FinalChainNativeSessionError::PreMagnoliaUnsupported)
                ),
                "{name} pending rejection"
            );
        }
        if trace {
            assert!(traced.is_ok(), "{name} trace");
        } else {
            assert!(
                matches!(
                    traced,
                    Err(native_session::FinalChainNativeSessionError::PreMagnoliaUnsupported)
                ),
                "{name} trace rejection"
            );
        }
        drop(simulation);
        drop(pending);
        drop(traced);
        assert_eq!(
            chain.last_block_number_typed().unwrap(),
            FinalChainBlockNumber::GENESIS
        );
        drop(chain);
        drop(storage);
        std::fs::remove_dir_all(path).unwrap();
    }
}

#[test]
fn genesis_dpos_escrow_uses_total_stake_and_preserves_contract_balance() {
    let path = temp_db_path("genesis-dpos-escrow");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let mut first_validator = genesis_validator([0x31; 20], U256::from(12u64));
    first_validator.delegations = vec![
        ([0x41; 20], u256_to_big_endian(U256::from(5u64))),
        ([0x31; 20], u256_to_big_endian(U256::from(7u64))),
    ];
    let second_validator = genesis_validator([0x32; 20], U256::from(8u64));
    let dpos_config = GenesisDposConfig {
        eligibility_balance_threshold: DposTokenAmount::from(U256::from(1u64)),
        vote_eligibility_balance_step: DposTokenAmount::from(U256::from(1u64)),
        validator_maximum_stake: DposTokenAmount::from(U256::from(1_000u64)),
        ..Default::default()
    };

    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        1_000_000.into(),
        0,
        vec![genesis_account(DPOS_CONTRACT_ADDRESS, U256::from(3u64))],
        vec![first_validator, second_validator],
        dpos_config,
        FinalChainRewardsConfig::default(),
    )
    .unwrap();

    let dpos_account = final_chain.account(DPOS_CONTRACT_ADDRESS).unwrap().unwrap();
    assert_eq!(dpos_account.nonce, 1);
    assert_eq!(*dpos_account.balance.as_u256(), U256::from(23u64));
    assert_eq!(
        final_chain
            .rewards_config
            .genesis_balance_sum
            .unwrap()
            .as_u256(),
        U256::from(23u64)
    );

    drop(final_chain);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn genesis_dpos_escrow_rejects_balance_overflow() {
    let path = temp_db_path("genesis-dpos-escrow-overflow");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let error = FinalChain::new(
        storage.clone(),
        1_000_000.into(),
        0,
        vec![genesis_account(DPOS_CONTRACT_ADDRESS, U256::one())],
        vec![genesis_validator([0x33; 20], U256::MAX)],
        GenesisDposConfig {
            eligibility_balance_threshold: DposTokenAmount::from(U256::MAX),
            vote_eligibility_balance_step: DposTokenAmount::from(U256::MAX),
            validator_maximum_stake: DposTokenAmount::from(U256::MAX),
            ..Default::default()
        },
    )
    .err()
    .expect("DPoS escrow overflow must reject genesis");

    assert!(
        error
            .to_string()
            .contains("genesis DPoS contract balance overflow"),
        "unexpected genesis error: {error:#}"
    );

    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn hardfork_activation_period_zero_is_active_from_genesis() {
    let zero_path = temp_db_path("hardfork-activation-zero");
    let zero_storage = Arc::new(Storage::new(Config::new(zero_path.clone())).unwrap());
    let zero_activation = FinalChain::new_with_rewards_config(
        zero_storage.clone(),
        0.into(),
        0,
        vec![],
        vec![],
        GenesisDposConfig::default(),
        FinalChainRewardsConfig {
            magnolia_period: 0.into(),
            cacti_period: 0.into(),
            dpos_delegation_locking_period: 5,
            cornus_period: 0.into(),
            cornus_delegation_locking_period: 9,
            cacti_delegation_locking_period: 17,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(zero_activation.magnolia_active(0.into()));
    assert!(zero_activation.cacti_active(0.into()));
    assert_eq!(zero_activation.dpos_delegation_locking_period(0.into()), 17);

    let boundary_path = temp_db_path("hardfork-activation-boundary");
    let boundary_storage = Arc::new(Storage::new(Config::new(boundary_path.clone())).unwrap());
    let boundary = FinalChain::new_with_rewards_config(
        boundary_storage.clone(),
        0.into(),
        0,
        vec![],
        vec![],
        GenesisDposConfig::default(),
        FinalChainRewardsConfig {
            magnolia_period: 2.into(),
            dpos_delegation_locking_period: 5,
            cornus_period: 2.into(),
            cornus_delegation_locking_period: 9,
            cacti_period: 3.into(),
            cacti_delegation_locking_period: 17,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(!boundary.magnolia_active(1.into()));
    assert!(boundary.magnolia_active(2.into()));
    assert!(!boundary.cacti_active(2.into()));
    assert!(boundary.cacti_active(3.into()));
    assert_eq!(boundary.dpos_delegation_locking_period(1.into()), 5);
    assert_eq!(boundary.dpos_delegation_locking_period(2.into()), 9);
    assert_eq!(boundary.dpos_delegation_locking_period(3.into()), 17);

    drop(zero_activation);
    drop(zero_storage);
    drop(boundary);
    drop(boundary_storage);
    let _ = std::fs::remove_dir_all(zero_path);
    let _ = std::fs::remove_dir_all(boundary_path);
}

#[test]
fn ficus_native_activation_is_inclusive_and_max_is_disabled() {
    let boundary_path = temp_db_path("ficus-native-activation-boundary");
    let boundary_storage = Arc::new(Storage::new(Config::new(boundary_path.clone())).unwrap());
    let boundary = FinalChain::new_with_rewards_config_and_ficus_activation(
        boundary_storage.clone(),
        0.into(),
        0,
        crate::FinalChainGenesisAllocation {
            accounts: vec![],
            validators: vec![],
        },
        GenesisDposConfig::default(),
        FinalChainRewardsConfig::default(),
        7.into(),
    )
    .unwrap();
    assert!(!boundary.ficus_active_at(6.into()));
    assert!(boundary.ficus_active_at(7.into()));

    let disabled_path = temp_db_path("ficus-native-activation-disabled");
    let disabled_storage = Arc::new(Storage::new(Config::new(disabled_path.clone())).unwrap());
    let disabled = FinalChain::new_with_rewards_config(
        disabled_storage.clone(),
        0.into(),
        0,
        vec![],
        vec![],
        GenesisDposConfig::default(),
        FinalChainRewardsConfig::default(),
    )
    .unwrap();
    assert!(!disabled.ficus_active_at(FinalChainBlockNumber::MAX));

    drop(boundary);
    drop(boundary_storage);
    drop(disabled);
    drop(disabled_storage);
    let _ = std::fs::remove_dir_all(boundary_path);
    let _ = std::fs::remove_dir_all(disabled_path);
}
