//! Checks reward reset, dynamic lambda, and execution status writes.

use super::*;

#[test]
fn reward_votes_reset_storage_request_commits_bundle_and_extra_vote_deletes() {
    let temp_dir = unique_temp_dir("rustaxa_consensus_pbft_reward_reset_request");
    {
        let storage =
            Storage::new(Config::new(temp_dir.clone())).expect("storage should initialize");
        let extra_hash = hash(44);
        let mut seed_batch = storage.create_write_batch();
        storage
            .batch_put_raw(
                &mut seed_batch,
                Column::ExtraRewardVotes,
                extra_hash.as_bytes(),
                b"stale",
            )
            .expect("extra reward vote should seed");
        storage
            .commit_write_batch_with_sync(seed_batch, false)
            .expect("extra reward vote seed should commit");
        let mut bundle = RlpStream::new_list(2);
        bundle.append(&vec![0x01_u8]);
        bundle.append(&vec![0x02_u8]);
        let bundle = bundle.out().to_vec();

        let result = apply_pbft_reward_votes_reset_storage(
            &storage,
            PbftRewardVotesResetStorageRequest {
                period: 10,
                round: 2,
                step: 5,
                block_hash: hash(99),
                reward_votes_bundle_rlp: bundle.clone(),
            },
            false,
        )
        .expect("typed reward-vote reset should apply");

        assert_eq!(result.status, PbftFinalizedPeriodApplyStatus::Applied);
        assert_eq!(result.reward_votes_reset_generation, 1);
        assert_eq!(storage.extra_reward_votes_reset_generation(), 1);
        assert_eq!(
            storage
                .get_raw(Column::LatestRoundTwoTPlusOneVotes, &[1])
                .expect("cert vote bundle should load"),
            Some(bundle.clone())
        );
        assert_eq!(
            storage
                .get_raw(Column::ExtraRewardVotes, extra_hash.as_bytes())
                .expect("extra reward vote should load"),
            None
        );
        assert_eq!(
            storage.pbft().finalized_reward_vote_cursor().unwrap(),
            Some(StoredFinalizedRewardVoteCursor {
                period: 10,
                round: 2,
                step: 5,
                block_hash: hash(99),
                votes_bundle_rlp: bundle.clone(),
            })
        );

        let repeated = apply_pbft_reward_votes_reset_storage(
            &storage,
            PbftRewardVotesResetStorageRequest {
                period: 10,
                round: 2,
                step: 5,
                block_hash: hash(99),
                reward_votes_bundle_rlp: storage
                    .get_raw(Column::LatestRoundTwoTPlusOneVotes, &[1])
                    .unwrap()
                    .unwrap(),
            },
            false,
        )
        .expect("repeated reward-vote reset should be idempotent");
        assert_eq!(
            repeated.status,
            PbftFinalizedPeriodApplyStatus::AlreadyAppliedSameValues
        );
        assert_eq!(repeated.reward_votes_reset_generation, 2);
        assert_eq!(storage.extra_reward_votes_reset_generation(), 2);
    }

    let _ = std::fs::remove_dir_all(temp_dir);
}

#[test]
fn reward_votes_reset_waits_for_in_flight_admission_write() {
    use std::sync::{Arc, mpsc};
    use std::time::Duration;

    let temp_dir = unique_temp_dir("rustaxa_reward_reset_serializes_admission");
    let storage = Arc::new(Storage::new(Config::new(temp_dir.clone())).unwrap());
    let extra_hash = hash(101);
    let (writer_locked_tx, writer_locked_rx) = mpsc::channel();
    let (continue_writer_tx, continue_writer_rx) = mpsc::channel();
    let writer_storage = storage.clone();
    let writer = std::thread::spawn(move || {
        let _guard = writer_storage.lock_extra_reward_votes().unwrap();
        writer_locked_tx.send(()).unwrap();
        continue_writer_rx.recv().unwrap();
        writer_storage
            .pbft()
            .write_extra_reward_vote(extra_hash, &[0x81])
            .unwrap();
    });
    writer_locked_rx.recv().unwrap();

    let (reset_done_tx, reset_done_rx) = mpsc::channel();
    let reset_storage = storage.clone();
    let reset = std::thread::spawn(move || {
        let result = apply_pbft_reward_votes_reset_storage(
            &reset_storage,
            PbftRewardVotesResetStorageRequest {
                period: 10,
                round: 2,
                step: 5,
                block_hash: hash(99),
                reward_votes_bundle_rlp: vec![0xc1, 0x01],
            },
            false,
        )
        .unwrap();
        reset_done_tx.send(result).unwrap();
    });
    assert!(
        reset_done_rx
            .recv_timeout(Duration::from_millis(50))
            .is_err()
    );

    continue_writer_tx.send(()).unwrap();
    writer.join().unwrap();
    let result = reset_done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    reset.join().unwrap();

    assert_eq!(result.status, PbftFinalizedPeriodApplyStatus::Applied);
    assert_ne!(result.reward_votes_reset_generation, 0);
    assert!(
        storage
            .pbft()
            .extra_reward_vote_hashes()
            .unwrap()
            .is_empty()
    );
    drop(storage);
    let _ = std::fs::remove_dir_all(temp_dir);
}

#[test]
fn append_dynamic_lambda_returns_applied_and_already_applied_paths() {
    let temp_dir = unique_temp_dir("rustaxa_consensus_pbft_finalize_dynamic_lambda");
    {
        let storage =
            Storage::new(Config::new(temp_dir.clone())).expect("storage should initialize");
        let mut pre_batch = storage.create_write_batch();
        storage
            .batch_put_raw(
                &mut pre_batch,
                Column::RoundsCountDynamicLambda,
                &SINGLE_VALUE_KEY,
                &10u32.to_le_bytes(),
            )
            .expect("preseed rounds_count should persist");
        storage
            .batch_put_raw(
                &mut pre_batch,
                Column::PbftMgrRoundStep,
                &[PBFT_MGR_FIELD_LAMBDA],
                &2u32.to_le_bytes(),
            )
            .expect("preseed lambda should persist");
        storage
            .commit_write_batch_with_sync(pre_batch, false)
            .expect("preseed commit should succeed");

        let mut write_set = storage_write_intent();
        write_set.persist_period_lambda = true;
        write_set.apply_dynamic_lambda_update = true;
        write_set.period_lambda = 2_000;

        let mut preapplied_batch = storage.create_write_batch();
        storage
            .batch_put_raw(
                &mut preapplied_batch,
                Column::PeriodLambda,
                &write_set.block_period.to_le_bytes(),
                &write_set.period_lambda.to_le_bytes(),
            )
            .expect("preseed period lambda should persist");
        storage
            .commit_write_batch_with_sync(preapplied_batch, false)
            .expect("preseed period lambda commit should succeed");

        let mut batch = storage.create_write_batch();
        let result = append_pbft_finalization_dynamic_lambda_storage_writes(
            &storage, &mut batch, &write_set, 10, 2,
        )
        .expect("dynamic lambda stage should be recognized");

        assert_eq!(
            result.status,
            PbftFinalizedPeriodApplyStatus::AlreadyAppliedSameValues
        );
        storage
            .commit_write_batch_with_sync(batch, false)
            .expect("idempotent dynamic lambda commit should succeed");
    }

    let _ = std::fs::remove_dir_all(temp_dir);
}

#[test]
fn append_executed_status_detects_existing_value() {
    let temp_dir = unique_temp_dir("rustaxa_consensus_pbft_finalize_executed_status");
    {
        let storage =
            Storage::new(Config::new(temp_dir.clone())).expect("storage should initialize");
        let mut pre_batch = storage.create_write_batch();
        storage
            .batch_put_raw(
                &mut pre_batch,
                Column::PbftMgrStatus,
                &[PBFT_MGR_STATUS_EXECUTED_BLOCK],
                &[1u8],
            )
            .expect("preseed executed status should persist");
        storage
            .commit_write_batch_with_sync(pre_batch, false)
            .expect("preseed executed status commit should succeed");

        let mut write_set = storage_write_intent();
        write_set.persist_executed_pbft_status = true;
        write_set.executed_pbft_status = true;

        let mut batch = storage.create_write_batch();
        let result = append_pbft_finalization_executed_status_storage_write(
            &storage, &mut batch, &write_set,
        )
        .expect("executed status path should be applied");
        assert_eq!(
            result.status,
            PbftFinalizedPeriodApplyStatus::AlreadyAppliedSameValues
        );

        storage
            .commit_write_batch_with_sync(batch, false)
            .expect("executed status commit should succeed");
    }

    let _ = std::fs::remove_dir_all(temp_dir);
}
