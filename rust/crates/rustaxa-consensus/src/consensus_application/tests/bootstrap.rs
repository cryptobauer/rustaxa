use super::*;

#[test]
fn restore_open_storage_uses_the_supplied_primary_handle() {
    let path = temp_path("consensus_bound_restore_primary");
    let unused_path = path.join("must_not_open");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).expect("storage"));
    let root = bootstrap(unused_path.clone())
        .restore_open_storage(storage.clone())
        .expect("restore from supplied primary");
    assert!(Arc::ptr_eq(&storage, &root.storage));
    assert!(!unused_path.exists());
    assert_eq!(
        storage
            .metadata()
            .status_field(StatusField::DbMajorVersion as u8)
            .expect("schema major"),
        7
    );
    drop(root);
    drop(storage);
    std::fs::remove_dir_all(path).expect("remove fixture");
}

#[test]
fn native_bootstrap_shares_pbft_ficus_activation_with_final_chain() {
    for activation in [10, u64::MAX] {
        let path = temp_path("consensus_bootstrap_ficus_source");
        let mut config = bootstrap(path.clone());
        config.consensus.pbft.ficus_activation_period = activation;
        let root = config.bootstrap().expect("root bootstraps");
        let chain = root.final_chain_for_bridge();
        assert!(!chain.ficus_active_at(9_u64.into()));
        assert_eq!(chain.ficus_active_at(10_u64.into()), activation == 10);
        assert_eq!(
            chain.ficus_active_at(FinalChainBlockNumber::MAX),
            activation == 10
        );
        drop(root);
        std::fs::remove_dir_all(path).expect("remove fixture");
    }
}

#[test]
fn native_bootstrap_initializes_fresh_storage_and_owns_all_siblings() {
    let path = temp_path("consensus_application_native_fresh");
    let root = bootstrap(path.clone())
        .bootstrap()
        .expect("root bootstraps");

    assert_eq!(
        root.storage
            .metadata()
            .status_field(StatusField::DbMajorVersion as u8)
            .unwrap(),
        7
    );
    assert_eq!(
        root.storage
            .metadata()
            .status_field(StatusField::DbMinorVersion as u8)
            .unwrap(),
        3
    );
    assert_eq!(
        root.storage
            .metadata()
            .status_field(StatusField::FinalChainRootPolicy as u8)
            .unwrap(),
        FINAL_CHAIN_CONCRETE_ROOT_POLICY_V1
    );
    assert_eq!(
        root.final_chain
            .committed_state_descriptor()
            .unwrap()
            .state_root,
        [3; 32]
    );
    assert_eq!(
        root.storage.metadata().genesis_hash().unwrap(),
        Some(vec![1; 32])
    );
    assert_eq!(root.dag_transaction.transaction_count().unwrap(), 0);
    assert!(std::ptr::eq(
        root.final_chain_for_bridge(),
        root.final_chain.as_ref()
    ));
    let network_api = root.consensus_network_api_for_bridge();
    let second_network_api = root.consensus_network_api_for_bridge();
    assert!(Arc::ptr_eq(&network_api, &second_network_api));

    drop(root);
    network_api
        .build_status_packet(crate::NetworkStatusPacketBuildRequest {
            initial: true,
            local_pbft_chain_size: 1,
            local_pbft_round: 1,
            local_dag_level: 0,
        })
        .expect("bound network API retains the application siblings");
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn root_bound_query_observes_live_pbft_progress() {
    let path = temp_path("consensus_application_live_pbft_query");
    let root = bootstrap(path.clone())
        .bootstrap()
        .expect("root bootstraps");
    let query = root.consensus_query_api_for_bridge();

    assert_eq!(query.pbft_progress().unwrap().finalized_period, 0);
    root.pbft_chain_update(H256::repeat_byte(2), H256::repeat_byte(3))
        .expect("PBFT head advances");
    let progress = query.pbft_progress().expect("live progress is readable");
    assert_eq!(progress.finalized_period, 1);
    assert_eq!(progress.non_empty_finalized_periods, 1);

    drop(query);
    drop(root);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn native_bootstrap_rejects_same_major_minor_mismatch_without_migrating() {
    let path = temp_path("consensus_application_native_restart");
    bootstrap(path.clone())
        .bootstrap()
        .expect("fresh bootstrap");

    let mut restarted = bootstrap(path.clone());
    restarted.schema_minor = 4;
    let error = match restarted.bootstrap() {
        Ok(_) => panic!("minor mismatch must fail closed"),
        Err(error) => error,
    };
    assert!(
        error
            .to_string()
            .contains("CONSENSUS_APPLICATION_SCHEMA_MINOR_MISMATCH")
    );

    let storage = Storage::new(Config::new(path.clone())).expect("storage reopens");
    assert_eq!(
        storage
            .metadata()
            .status_field(StatusField::DbMinorVersion as u8)
            .unwrap(),
        3
    );
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn native_bootstrap_rejects_exact_genesis_mismatch() {
    let path = temp_path("consensus_application_native_genesis_mismatch");
    bootstrap(path.clone())
        .bootstrap()
        .expect("fresh bootstrap");

    let mut mismatched = bootstrap(path.clone());
    mismatched.storage_genesis_hash = H256::repeat_byte(2);
    let error = match mismatched.bootstrap() {
        Ok(_) => panic!("genesis mismatch must reject bootstrap"),
        Err(error) => error,
    };
    assert!(
        error
            .to_string()
            .contains("CONSENSUS_APPLICATION_GENESIS_MISMATCH")
    );

    let storage = Storage::new(Config::new(path.clone())).expect("storage reopens");
    assert_eq!(
        storage.metadata().genesis_hash().unwrap(),
        Some(vec![1; 32])
    );
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn native_bootstrap_rejects_markerless_synthetic_final_chain_history() {
    let path = temp_path("consensus_application_synthetic_root_rebuild");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).expect("storage"));
    FinalChain::new(
        storage.clone(),
        FinalChainGas::ZERO,
        0,
        Vec::new(),
        Vec::new(),
        GenesisDposConfig::default(),
    )
    .expect("legacy synthetic fixture");
    drop(storage);

    let error = match bootstrap(path.clone()).bootstrap() {
        Ok(_) => panic!("markerless history must require rebuild"),
        Err(error) => error,
    };
    assert!(
        error
            .to_string()
            .contains("FINAL_CHAIN_CONCRETE_ROOT_REBUILD_REQUIRED")
    );
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn native_bootstrap_rejects_ahead_state_api_for_empty_final_chain() {
    let path = temp_path("consensus_application_ahead_state_api");
    let mut config = bootstrap(path.clone());
    config.final_chain.state_api_committed_period = 1;
    let error = match config.bootstrap() {
        Ok(_) => panic!("ahead concrete state without FinalChain is ambiguous"),
        Err(error) => error,
    };
    assert!(
        error
            .to_string()
            .contains("FINAL_CHAIN_CONCRETE_ROOT_REBUILD_REQUIRED")
    );
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn native_bootstrap_pairs_and_rejects_swapped_concrete_database() {
    let path = temp_path("consensus_application_concrete_database_pairing");
    let root = bootstrap(path.clone())
        .bootstrap()
        .expect("fresh bootstrap");
    let chain_id = root.final_chain.concrete_chain_identity().unwrap();
    root.final_chain
        .verify_or_initialize_concrete_state_pairing(
            crate::concrete_state_projection::FinalChainConcreteIdentity {
                policy_version: 1,
                database_id: [7; 32],
                chain_id,
            },
        )
        .expect("first concrete database pairs");
    drop(root);

    let restarted = bootstrap(path.clone()).bootstrap().expect("paired restart");
    let error = restarted
        .final_chain
        .verify_or_initialize_concrete_state_pairing(
            crate::concrete_state_projection::FinalChainConcreteIdentity {
                policy_version: 1,
                database_id: [8; 32],
                chain_id,
            },
        )
        .expect_err("swapped concrete database must reject");
    assert!(
        error
            .to_string()
            .contains("FINAL_CHAIN_CONCRETE_ROOT_REBUILD_REQUIRED")
    );
    drop(restarted);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn native_bootstrap_rejects_tampered_concrete_pairing_identity() {
    let path = temp_path("consensus_application_concrete_pairing_tamper");
    let root = bootstrap(path.clone())
        .bootstrap()
        .expect("fresh bootstrap");
    let chain_id = root.final_chain.concrete_chain_identity().unwrap();
    root.final_chain
        .verify_or_initialize_concrete_state_pairing(
            crate::concrete_state_projection::FinalChainConcreteIdentity {
                policy_version: 1,
                database_id: [9; 32],
                chain_id,
            },
        )
        .expect("pair database");
    root.storage
        .final_chain()
        .write_concrete_state_pairing(&rlp::encode_list::<Vec<u8>, _>(&[
            vec![1],
            vec![1; 32],
            vec![9; 32],
            vec![0xaa; 32],
        ]))
        .expect("tamper pairing");
    drop(root);

    let error = match bootstrap(path.clone()).bootstrap() {
        Ok(_) => panic!("tampered chain identity must reject"),
        Err(error) => error,
    };
    assert!(
        error
            .to_string()
            .contains("FINAL_CHAIN_CONCRETE_ROOT_REBUILD_REQUIRED")
    );
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn native_bootstrap_rejects_existing_schema_major_mismatch() {
    let path = temp_path("consensus_application_native_schema_mismatch");
    bootstrap(path.clone())
        .bootstrap()
        .expect("fresh bootstrap");

    let mut mismatched = bootstrap(path.clone());
    mismatched.schema_major = 8;
    let error = match mismatched.bootstrap() {
        Ok(_) => panic!("schema major mismatch must reject bootstrap"),
        Err(error) => error,
    };
    assert!(
        error
            .to_string()
            .contains("CONSENSUS_APPLICATION_SCHEMA_MAJOR_MISMATCH")
    );

    let storage = Storage::new(Config::new(path.clone())).expect("storage reopens");
    assert_eq!(
        storage
            .metadata()
            .status_field(StatusField::DbMajorVersion as u8)
            .unwrap(),
        7
    );
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn native_bootstrap_failure_publishes_no_root_or_dag_mapping() {
    let path = temp_path("consensus_application_native_failure");
    let mut invalid = bootstrap(path.clone());
    invalid.consensus.pbft.pillar_blocks_interval = 1;
    let error = match invalid.bootstrap() {
        Ok(_) => panic!("invalid PBFT config must reject bootstrap"),
        Err(error) => error,
    };
    assert!(!error.to_string().is_empty());

    let storage = Storage::new(Config::new(path.clone())).expect("storage reopens");
    assert_eq!(storage.dag().proposal_period_at_level(100).unwrap(), None);
    assert_eq!(
        storage.metadata().genesis_hash().unwrap(),
        Some(vec![1; 32])
    );
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn fresh_stores_share_genesis_and_reject_reinitialization() {
    let parent = tempfile::tempdir().unwrap();
    let destination = parent.path().join("storage");
    let config = bootstrap(destination.clone());
    let identity: [u8; 32] = concrete_chain_config_identity(config.storage_genesis_hash)
        .try_into()
        .unwrap();
    config.initialize_fresh().unwrap();
    let inspect = || {
        rustaxa_storage::ConcreteStateLifecycle::inspect_existing(
            destination.join("state_db"),
            identity,
        )
        .unwrap()
    };
    let original = inspect();
    let application = bootstrap(destination.clone()).bootstrap().unwrap();
    assert_eq!(
        application
            .final_chain
            .committed_state_descriptor()
            .unwrap()
            .state_root,
        original.committed.state_root
    );
    assert!(
        application
            .storage
            .final_chain()
            .account_snapshot_raw(0)
            .unwrap()
            .is_some()
    );
    drop(application);
    assert!(bootstrap(destination.clone()).initialize_fresh().is_err());
    let detached = parent.path().join("detached");
    std::fs::rename(destination.join("state_db"), &detached).unwrap();
    assert!(bootstrap(destination.clone()).initialize_fresh().is_err());
    assert!(!destination.join("state_db").exists());
    std::fs::rename(detached, destination.join("state_db")).unwrap();
    assert_eq!(original, inspect());
}
