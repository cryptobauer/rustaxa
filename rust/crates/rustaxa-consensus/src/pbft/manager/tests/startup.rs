//! Checks cursor restore, flag recovery, and startup state rejection.

use super::*;

#[test]
fn startup_restore_normalizes_cursor_and_restores_status_flags() {
    let snapshot = restore_pbft_manager_runtime(startup_fact(2, 2));

    assert_eq!(snapshot.status, PbftManagerStartupRestoreStatus::Ready);
    assert_eq!(snapshot.state, PbftManagerRuntimeStateCode::Finish);
    assert_eq!(snapshot.round, 2);
    assert_eq!(snapshot.step, 4);
    assert_eq!(snapshot.current_round_lambda_ms, 500);
    assert_eq!(snapshot.rounds_count_dynamic_lambda, 7);
    assert_eq!(snapshot.dynamic_lambda_ms, 1_500);
    assert!(snapshot.executed_pbft_block);
    assert!(snapshot.already_next_voted_value);
    assert!(!snapshot.already_next_voted_null);
    assert!(snapshot.persist_normalized_step);
    assert_eq!(snapshot.broadcast_votes_counter, 1);
    assert_eq!(snapshot.rebroadcast_votes_counter, 1);
    assert_eq!(snapshot.broadcast_reward_votes_counter, 1);
    assert_eq!(snapshot.rebroadcast_reward_votes_counter, 1);
    assert!(!snapshot.has_cert_voted_block);
    assert_eq!(snapshot.cert_voted_block_hash, H256::zero());
}

#[test]
fn startup_restore_maps_scratch_and_finish_polling_states() {
    let scratch = restore_pbft_manager_runtime(startup_fact(1, 1));
    assert_eq!(scratch.state, PbftManagerRuntimeStateCode::ValueProposal);
    assert_eq!(scratch.step, 1);
    assert!(!scratch.persist_normalized_step);
    assert!(!scratch.reset_second_finish_start);

    let polling = restore_pbft_manager_runtime(startup_fact(4, 5));
    assert_eq!(polling.state, PbftManagerRuntimeStateCode::FinishPolling);
    assert_eq!(polling.step, 5);
    assert!(polling.reset_second_finish_start);
}

#[test]
fn startup_restore_rejects_missing_cacti_dynamic_lambda() {
    let mut fact = startup_fact(1, 1);
    fact.persisted_dynamic_lambda_ms = 1;
    let snapshot = restore_pbft_manager_runtime(fact);

    assert_eq!(
        snapshot.status,
        PbftManagerStartupRestoreStatus::InvalidFact
    );
    assert_eq!(
        snapshot.error_code,
        "PBFT_MANAGER_STARTUP_MISSING_DYNAMIC_LAMBDA"
    );
}

#[test]
fn storage_startup_restore_reads_rust_storage_and_persists_normalized_step() {
    let temp_dir = unique_temp_dir("rustaxa_consensus_pbft_manager_storage_startup");
    {
        let storage =
            Storage::new(Config::new(temp_dir.clone())).expect("storage should initialize");
        storage
            .pbft()
            .write_manager_field(PBFT_MGR_FIELD_ROUND, 2)
            .expect("round should persist");
        storage
            .pbft()
            .write_manager_field(PBFT_MGR_FIELD_STEP, 2)
            .expect("step should persist");
        storage
            .pbft()
            .write_manager_status(PBFT_MGR_STATUS_EXECUTED_BLOCK, true)
            .expect("executed status should persist");
        storage
            .pbft()
            .write_manager_status(PBFT_MGR_STATUS_NEXT_VOTED_SOFT_VALUE, true)
            .expect("next-voted status should persist");

        let mut deferred =
            prepare_pbft_manager_runtime_from_storage(&storage, storage_startup_fact())
                .expect("manager step should prepare");
        assert!(deferred.snapshot().persist_normalized_step);
        assert_eq!(
            storage.pbft().manager_field(PBFT_MGR_FIELD_STEP).unwrap(),
            Some(2)
        );
        storage
            .pbft()
            .write_manager_field(PBFT_MGR_FIELD_STEP, 3)
            .unwrap();
        let stale = deferred
            .persist_prepared_startup_step(&storage)
            .unwrap_err();
        assert_eq!(stale.to_string(), "PBFT_MANAGER_STARTUP_CURSOR_CHANGED");
        assert!(deferred.snapshot().persist_normalized_step);
        assert_eq!(
            storage.pbft().manager_field(PBFT_MGR_FIELD_STEP).unwrap(),
            Some(3)
        );

        let runtime = create_pbft_manager_runtime_from_storage(&storage, storage_startup_fact())
            .expect("runtime should restore from Rust storage");
        let snapshot = runtime.snapshot();

        assert_eq!(snapshot.status, PbftManagerStartupRestoreStatus::Ready);
        assert_eq!(snapshot.state, PbftManagerRuntimeStateCode::Finish);
        assert_eq!(snapshot.round, 2);
        assert_eq!(snapshot.step, 4);
        assert_eq!(snapshot.current_round_lambda_ms, 1_000);
        assert!(snapshot.executed_pbft_block);
        assert!(snapshot.already_next_voted_value);
        assert!(!snapshot.already_next_voted_null);
        assert!(!snapshot.persist_normalized_step);
        assert_eq!(
            storage
                .pbft()
                .manager_field(PBFT_MGR_FIELD_STEP)
                .expect("normalized step should load"),
            Some(4),
        );
    }

    let _ = std::fs::remove_dir_all(temp_dir);
}

#[test]
fn storage_startup_restore_rejects_corrupt_rust_storage() {
    let temp_dir = unique_temp_dir("rustaxa_consensus_pbft_manager_storage_corrupt_startup");
    {
        let storage =
            Storage::new(Config::new(temp_dir.clone())).expect("storage should initialize");
        storage
            .pbft()
            .write_manager_field(PBFT_MGR_FIELD_ROUND, 0)
            .expect("corrupt round should persist");

        let err = create_pbft_manager_runtime_from_storage(&storage, storage_startup_fact())
            .expect_err("corrupt cursor should reject startup");
        assert_eq!(err.to_string(), "PBFT_MANAGER_STARTUP_INVALID_CURSOR");
    }

    let _ = std::fs::remove_dir_all(temp_dir);
}

#[test]
fn storage_startup_restore_rejects_missing_cacti_lambda_without_mutation() {
    let temp_dir = unique_temp_dir("rustaxa_consensus_pbft_manager_missing_cacti_lambda");
    {
        let storage =
            Storage::new(Config::new(temp_dir.clone())).expect("storage should initialize");
        storage
            .pbft()
            .write_manager_field(PBFT_MGR_FIELD_ROUND, 1)
            .expect("round seed should persist");
        storage
            .pbft()
            .write_manager_field(PBFT_MGR_FIELD_STEP, 1)
            .expect("step seed should persist");
        let mut fact = storage_startup_fact();
        fact.cacti_active_at_chain_size = true;

        let error = create_pbft_manager_runtime_from_storage(&storage, fact)
            .expect_err("missing Cacti lambda should reject startup");

        assert!(
            error
                .to_string()
                .contains("PBFT_MANAGER_STARTUP_MISSING_DYNAMIC_LAMBDA")
        );
        assert_eq!(
            storage
                .pbft()
                .manager_field(PBFT_MGR_FIELD_STEP)
                .expect("step should load"),
            Some(1),
        );
    }

    let _ = std::fs::remove_dir_all(temp_dir);
}
