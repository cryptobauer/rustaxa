//! Checks durable cursor, vote, and status writes.

use super::*;

#[test]
fn runtime_cursor_field_storage_persists_round_and_step_only() {
    let temp_dir = unique_temp_dir("rustaxa_consensus_pbft_manager_cursor_field");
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
        storage
            .pbft()
            .write_manager_field(PBFT_MGR_FIELD_LAMBDA, 1_500)
            .expect("lambda seed should persist");
        let mut runtime =
            create_pbft_manager_runtime_from_storage(&storage, storage_startup_fact())
                .expect("runtime should restore from Rust storage");

        apply_pbft_manager_cursor_field_storage(&storage, PBFT_MGR_FIELD_ROUND, 7)
            .expect("round cursor should persist");
        runtime.apply_committed_cursor_field(PBFT_MGR_FIELD_ROUND, 7);
        apply_pbft_manager_cursor_field_storage(&storage, PBFT_MGR_FIELD_STEP, 9)
            .expect("step cursor should persist");
        runtime.apply_committed_cursor_field(PBFT_MGR_FIELD_STEP, 9);
        let err = apply_pbft_manager_cursor_field_storage(&storage, PBFT_MGR_FIELD_LAMBDA, 1)
            .expect_err("dynamic lambda should not use cursor field API");

        let snapshot = runtime.snapshot();
        assert_eq!(snapshot.round, 7);
        assert_eq!(snapshot.step, 9);
        assert_eq!(
            storage
                .pbft()
                .manager_field(PBFT_MGR_FIELD_ROUND)
                .expect("round should load"),
            Some(7),
        );
        assert_eq!(
            storage
                .pbft()
                .manager_field(PBFT_MGR_FIELD_STEP)
                .expect("step should load"),
            Some(9),
        );
        assert!(
            err.to_string()
                .contains("unsupported PBFT manager cursor field")
        );
    }

    let _ = std::fs::remove_dir_all(temp_dir);
}

#[test]
fn cert_voted_block_storage_write_persists_legacy_payload() {
    let temp_dir = unique_temp_dir("rustaxa_consensus_pbft_manager_cert_voted_write");
    {
        let storage =
            Storage::new(Config::new(temp_dir.clone())).expect("storage should initialize");

        save_cert_voted_block_in_round_storage(&storage, 5, &[0xC0])
            .expect("cert-voted block should persist");
        let err = save_cert_voted_block_in_round_storage(&storage, 6, &[])
            .expect_err("empty PBFT block payload should reject");

        let payload = storage
            .pbft()
            .cert_voted_block_in_round_rlp()
            .expect("cert-voted block should load")
            .expect("cert-voted block should exist");
        let rlp = rlp::Rlp::new(&payload);
        assert_eq!(rlp.item_count().unwrap(), 2);
        assert_eq!(rlp.at(0).unwrap().as_val::<u64>().unwrap(), 5);
        assert_eq!(rlp.at(1).unwrap().as_raw(), &[0xC0]);
        assert_eq!(
            err.to_string(),
            "PBFT_MANAGER_CERT_VOTED_BLOCK_EMPTY_PAYLOAD"
        );
    }

    let _ = std::fs::remove_dir_all(temp_dir);
}

#[test]
fn transition_storage_apply_commits_manager_status_and_own_vote_cleanup() {
    let temp_dir = unique_temp_dir("rustaxa_consensus_pbft_manager_transition_storage");
    {
        let storage =
            Storage::new(Config::new(temp_dir.clone())).expect("storage should initialize");
        let own_hash = H256::from([0xAB; 32]);
        storage
            .pbft()
            .write_manager_field(PBFT_MGR_FIELD_ROUND, 1)
            .expect("round seed should persist");
        storage
            .pbft()
            .write_manager_field(PBFT_MGR_FIELD_STEP, 1)
            .expect("step seed should persist");
        storage
            .pbft()
            .write_manager_status(PBFT_MGR_STATUS_NEXT_VOTED_SOFT_VALUE, true)
            .expect("soft next status should persist");
        storage
            .pbft()
            .write_manager_status(PBFT_MGR_STATUS_NEXT_VOTED_NULL_BLOCK_HASH, true)
            .expect("null next status should persist");
        storage
            .pbft()
            .write_cert_voted_block_in_round(1, &[0xC0])
            .expect("cert-voted seed should persist");
        storage
            .pbft()
            .write_own_verified_vote(own_hash, &[0xC1])
            .expect("own vote should persist");

        let mut plan = plan_pbft_manager_transition(transition_fact(
            PbftManagerTransitionKind::ResetConsensus,
        ));
        plan.remove_cert_voted_block = true;
        let result = apply_pbft_manager_transition_storage(&storage, &plan, &[own_hash], false)
            .expect("transition storage should return a result");

        assert_eq!(result.status, PbftManagerTransitionStorageStatus::Applied);
        assert_eq!(result.applied_writes, 6);
        assert_eq!(
            storage
                .pbft()
                .manager_field(PBFT_MGR_FIELD_ROUND)
                .expect("round should load"),
            Some(4),
        );
        assert_eq!(
            storage
                .pbft()
                .manager_field(PBFT_MGR_FIELD_STEP)
                .expect("step should load"),
            Some(1),
        );
        assert_eq!(
            storage
                .pbft()
                .manager_status(PBFT_MGR_STATUS_NEXT_VOTED_SOFT_VALUE)
                .expect("soft next status should load"),
            Some(false),
        );
        assert_eq!(
            storage
                .pbft()
                .manager_status(PBFT_MGR_STATUS_NEXT_VOTED_NULL_BLOCK_HASH)
                .expect("null next status should load"),
            Some(false),
        );
        assert!(
            storage
                .pbft()
                .cert_voted_block_in_round_rlp()
                .expect("cert-voted block should load")
                .is_none()
        );
        assert!(
            storage
                .pbft()
                .own_verified_votes_rlp()
                .expect("own votes should load")
                .is_empty()
        );
    }

    let _ = std::fs::remove_dir_all(temp_dir);
}

#[test]
fn transition_storage_rejects_unexpected_own_vote_hash_without_mutation() {
    let temp_dir = unique_temp_dir("rustaxa_consensus_pbft_manager_transition_storage_reject");
    {
        let storage =
            Storage::new(Config::new(temp_dir.clone())).expect("storage should initialize");
        storage
            .pbft()
            .write_manager_field(PBFT_MGR_FIELD_ROUND, 3)
            .expect("round seed should persist");

        let mut plan =
            plan_pbft_manager_transition(transition_fact(PbftManagerTransitionKind::ToFilter));
        plan.clear_own_votes = false;
        let result = apply_pbft_manager_transition_storage(
            &storage,
            &plan,
            &[H256::from([0xCD; 32])],
            false,
        )
        .expect("transition storage should return a rejection");

        assert_eq!(result.status, PbftManagerTransitionStorageStatus::Rejected);
        assert_eq!(
            result.error_code,
            "PBFT_MANAGER_TRANSITION_STORAGE_UNEXPECTED_OWN_VOTE_HASHES"
        );
        assert_eq!(
            storage
                .pbft()
                .manager_field(PBFT_MGR_FIELD_ROUND)
                .expect("round should load"),
            Some(3),
        );
    }

    let _ = std::fs::remove_dir_all(temp_dir);
}

#[test]
fn next_voted_status_storage_persists_only_next_vote_family() {
    let temp_dir = unique_temp_dir("rustaxa_consensus_pbft_manager_next_voted_status");
    {
        let storage =
            Storage::new(Config::new(temp_dir.clone())).expect("storage should initialize");
        let mut runtime =
            create_pbft_manager_runtime_from_storage(&storage, storage_startup_fact())
                .expect("runtime should restore from Rust storage");

        apply_next_voted_status_storage(&storage, PBFT_MGR_STATUS_NEXT_VOTED_SOFT_VALUE)
            .expect("soft next-voted status should persist");
        runtime.apply_committed_next_voted_status(PBFT_MGR_STATUS_NEXT_VOTED_SOFT_VALUE);
        apply_next_voted_status_storage(&storage, PBFT_MGR_STATUS_NEXT_VOTED_NULL_BLOCK_HASH)
            .expect("null next-voted status should persist");
        runtime.apply_committed_next_voted_status(PBFT_MGR_STATUS_NEXT_VOTED_NULL_BLOCK_HASH);
        let err = apply_next_voted_status_storage(&storage, PBFT_MGR_STATUS_EXECUTED_BLOCK)
            .expect_err("generic PBFT manager status should reject");

        let snapshot = runtime.snapshot();
        assert!(snapshot.already_next_voted_value);
        assert!(snapshot.already_next_voted_null);
        assert_eq!(
            storage
                .pbft()
                .manager_status(PBFT_MGR_STATUS_NEXT_VOTED_SOFT_VALUE)
                .expect("soft status should load"),
            Some(true),
        );
        assert_eq!(
            storage
                .pbft()
                .manager_status(PBFT_MGR_STATUS_NEXT_VOTED_NULL_BLOCK_HASH)
                .expect("null status should load"),
            Some(true),
        );
        assert_eq!(
            err.to_string(),
            "PBFT_MANAGER_NEXT_VOTED_STATUS_UNSUPPORTED"
        );
    }

    let _ = std::fs::remove_dir_all(temp_dir);
}

#[test]
fn executed_block_reset_persists_before_runtime_publication() {
    let temp_dir = unique_temp_dir("rustaxa_consensus_pbft_manager_executed_reset");
    {
        let storage =
            Storage::new(Config::new(temp_dir.clone())).expect("storage should initialize");
        storage
            .pbft()
            .write_manager_status(PBFT_MGR_STATUS_EXECUTED_BLOCK, true)
            .expect("executed status should persist");
        let mut runtime =
            create_pbft_manager_runtime_from_storage(&storage, storage_startup_fact())
                .expect("runtime should restore from Rust storage");
        assert!(runtime.snapshot().executed_pbft_block);

        apply_executed_block_reset_storage(&storage).expect("executed-block reset should persist");
        runtime.apply_committed_executed_block_reset();

        assert!(!runtime.snapshot().executed_pbft_block);
        assert_eq!(
            storage
                .pbft()
                .manager_status(PBFT_MGR_STATUS_EXECUTED_BLOCK)
                .expect("executed status should load"),
            Some(false),
        );
    }

    let _ = std::fs::remove_dir_all(temp_dir);
}
