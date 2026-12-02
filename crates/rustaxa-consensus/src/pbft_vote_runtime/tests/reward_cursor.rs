//! Checks generation-bound and idempotent reward cursor commits.

use super::*;
use crate::pbft_vote_runtime::restore::inspect_restored_weighted_vote;

#[test]
fn reward_cursor_commit_is_generation_bound_idempotent_and_retryable() {
    let path = crate::test_paths::new_path("rustaxa_reward_cursor_commit");
    let storage = Storage::new(Config::new(path.clone())).unwrap();
    let weighted = build_weighted_pbft_vote_payload(&vote_rlp([11; 32], 3), 7).unwrap();
    let bundle = build_weighted_pbft_vote_bundle(std::slice::from_ref(&weighted)).unwrap();
    storage
        .pbft()
        .replace_two_t_plus_one_votes(1, &bundle)
        .unwrap();
    let cursor = RewardVoteCursor {
        period: 12,
        round: 2,
        step: 3,
        block_hash: H256::from([11; 32]),
    };
    let mut initial_cursor_batch = storage.create_write_batch();
    storage
        .pbft()
        .write_finalized_reward_vote_cursor_in_batch(
            &mut initial_cursor_batch,
            rustaxa_storage::StoredFinalizedRewardVoteCursor {
                period: cursor.period,
                round: cursor.round,
                step: cursor.step,
                block_hash: cursor.block_hash,
                votes_bundle_rlp: bundle.clone(),
            },
        )
        .unwrap();
    storage
        .commit_write_batch_with_sync(initial_cursor_batch, false)
        .unwrap();
    let mut runtime = PbftVoteAdmissionRuntime::restore_from_storage(&storage).unwrap();
    assert_eq!(runtime.reward_vote_cursor(), Some(cursor));
    runtime.reward_vote_cursor = None;

    let rejected = runtime
        .commit_reward_vote_cursor(&storage, cursor, 1)
        .unwrap();
    assert_eq!(rejected.status, RewardVoteCursorCommitStatus::Rejected);
    assert!(runtime.reward_vote_cursor().is_none());

    let generation = {
        let guard = storage.lock_extra_reward_votes().unwrap();
        let mut batch = storage.create_write_batch();
        storage
            .pbft()
            .write_finalized_reward_vote_cursor_in_batch(
                &mut batch,
                rustaxa_storage::StoredFinalizedRewardVoteCursor {
                    period: cursor.period,
                    round: cursor.round,
                    step: cursor.step,
                    block_hash: cursor.block_hash,
                    votes_bundle_rlp: bundle.clone(),
                },
            )
            .unwrap();
        guard.commit_reset_batch(batch, false).unwrap()
    };
    let mut corrupt_cursor_batch = storage.create_write_batch();
    storage
        .pbft()
        .write_finalized_reward_vote_cursor_in_batch(
            &mut corrupt_cursor_batch,
            rustaxa_storage::StoredFinalizedRewardVoteCursor {
                period: cursor.period,
                round: cursor.round,
                step: cursor.step,
                block_hash: cursor.block_hash,
                votes_bundle_rlp: vec![0xc1, 0x01],
            },
        )
        .unwrap();
    storage
        .commit_write_batch_with_sync(corrupt_cursor_batch, false)
        .unwrap();
    let durable_reject = runtime
        .commit_reward_vote_cursor(&storage, cursor, generation)
        .unwrap();
    assert_eq!(
        durable_reject.status,
        RewardVoteCursorCommitStatus::Rejected
    );
    assert!(runtime.reward_vote_cursor().is_none());

    let mut restore_cursor_batch = storage.create_write_batch();
    storage
        .pbft()
        .write_finalized_reward_vote_cursor_in_batch(
            &mut restore_cursor_batch,
            rustaxa_storage::StoredFinalizedRewardVoteCursor {
                period: cursor.period,
                round: cursor.round,
                step: cursor.step,
                block_hash: cursor.block_hash,
                votes_bundle_rlp: bundle.clone(),
            },
        )
        .unwrap();
    storage
        .commit_write_batch_with_sync(restore_cursor_batch, false)
        .unwrap();
    let applied = runtime
        .commit_reward_vote_cursor(&storage, cursor, generation)
        .unwrap();
    assert_eq!(applied.status, RewardVoteCursorCommitStatus::Applied);
    let repeated = runtime
        .commit_reward_vote_cursor(&storage, cursor, generation)
        .unwrap();
    assert_eq!(
        repeated.status,
        RewardVoteCursorCommitStatus::AlreadyCurrent
    );
    assert_eq!(runtime.reward_vote_cursor(), Some(cursor));
    let newer_replay_generation = {
        let guard = storage.lock_extra_reward_votes().unwrap();
        guard
            .commit_reset_batch(storage.create_write_batch(), false)
            .unwrap()
    };
    let newer_replay = runtime
        .commit_reward_vote_cursor(&storage, cursor, newer_replay_generation)
        .unwrap();
    assert_eq!(
        newer_replay.status,
        RewardVoteCursorCommitStatus::AlreadyCurrent
    );
    assert_eq!(
        runtime.reward_vote_cursor_reset_generation,
        newer_replay_generation
    );

    let install_candidate = |runtime: &mut PbftVoteAdmissionRuntime,
                             storage: &Storage,
                             period,
                             round,
                             block_hash: [u8; 32]| {
        let canonical = vote_rlp_for(block_hash, period, round, 3, NODE_SECRET_TWO);
        let inspection = inspect_restored_weighted_vote(
            &build_weighted_pbft_vote_payload(&canonical, 40)
                .unwrap()
                .vote_rlp,
        )
        .unwrap();
        let weighted = build_weighted_pbft_vote_payload(&canonical, 40).unwrap();
        runtime
            .verified_votes_mut()
            .add_verified_vote(
                VerifiedVote::new(
                    inspection.vote_hash,
                    inspection.block_hash,
                    inspection.recovered_voter,
                    inspection.period,
                    inspection.round,
                    inspection.step,
                    inspection.vote_type,
                    inspection.embedded_weight,
                )
                .unwrap(),
                None,
            )
            .unwrap();
        runtime.payloads.insert(
            weighted.hash,
            PbftVoteRuntimePayload {
                slashing: build_slashing_pbft_vote_payload(&canonical).unwrap(),
                weighted: weighted.clone(),
            },
        );
        let inserted = runtime
            .verified_votes_mut()
            .insert_two_t_plus_one_voted_block(
                period,
                round,
                TwoTPlusOneVotedBlockType::CertVotedBlock,
                block_hash.into(),
                3,
            );
        assert!(inserted.round_found);
        let bundle = build_weighted_pbft_vote_bundle(&[weighted]).unwrap();
        storage
            .pbft()
            .replace_two_t_plus_one_votes(1, &bundle)
            .unwrap();
        let generation = {
            let guard = storage.lock_extra_reward_votes().unwrap();
            let mut batch = storage.create_write_batch();
            storage
                .pbft()
                .write_finalized_reward_vote_cursor_in_batch(
                    &mut batch,
                    rustaxa_storage::StoredFinalizedRewardVoteCursor {
                        period,
                        round,
                        step: 3,
                        block_hash: block_hash.into(),
                        votes_bundle_rlp: bundle,
                    },
                )
                .unwrap();
            guard.commit_reset_batch(batch, false).unwrap()
        };
        (
            RewardVoteCursor {
                period,
                round,
                step: 3,
                block_hash: block_hash.into(),
            },
            generation,
        )
    };
    let (same_period_conflict, conflict_generation) =
        install_candidate(&mut runtime, &storage, 12, 3, [12; 32]);
    let conflict = runtime
        .commit_reward_vote_cursor(&storage, same_period_conflict, conflict_generation)
        .unwrap();
    assert_eq!(conflict.status, RewardVoteCursorCommitStatus::Rejected);
    assert_eq!(conflict.error_code, "PBFT_REWARD_CURSOR_NOT_MONOTONIC");
    assert_eq!(runtime.reward_vote_cursor(), Some(cursor));

    let (newer, newer_generation) = install_candidate(&mut runtime, &storage, 13, 1, [13; 32]);
    let advanced = runtime
        .commit_reward_vote_cursor(&storage, newer, newer_generation)
        .unwrap();
    assert_eq!(advanced.status, RewardVoteCursorCommitStatus::Applied);
    assert_eq!(runtime.reward_vote_cursor(), Some(newer));

    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn reward_cursor_reset_generation_is_single_use_for_new_cursor() {
    let path = crate::test_paths::new_path("rustaxa_reward_cursor_single_use");
    let storage = Storage::new(Config::new(path.clone())).unwrap();
    let first_weighted =
        build_weighted_pbft_vote_payload(&vote_rlp_for([21; 32], 12, 1, 3, NODE_SECRET), 7)
            .unwrap();
    let first_bundle =
        build_weighted_pbft_vote_bundle(std::slice::from_ref(&first_weighted)).unwrap();
    storage
        .pbft()
        .replace_two_t_plus_one_votes(1, &first_bundle)
        .unwrap();
    let first = RewardVoteCursor {
        period: 12,
        round: 1,
        step: 3,
        block_hash: [21; 32].into(),
    };
    let mut first_cursor_batch = storage.create_write_batch();
    storage
        .pbft()
        .write_finalized_reward_vote_cursor_in_batch(
            &mut first_cursor_batch,
            rustaxa_storage::StoredFinalizedRewardVoteCursor {
                period: first.period,
                round: first.round,
                step: first.step,
                block_hash: first.block_hash,
                votes_bundle_rlp: first_bundle.clone(),
            },
        )
        .unwrap();
    storage
        .commit_write_batch_with_sync(first_cursor_batch, false)
        .unwrap();
    let mut runtime = PbftVoteAdmissionRuntime::restore_from_storage(&storage).unwrap();
    assert_eq!(runtime.reward_vote_cursor(), Some(first));
    runtime.reward_vote_cursor = None;
    let generation_one = {
        let guard = storage.lock_extra_reward_votes().unwrap();
        guard
            .commit_reset_batch(storage.create_write_batch(), false)
            .unwrap()
    };
    assert_eq!(
        runtime
            .commit_reward_vote_cursor(&storage, first, generation_one)
            .unwrap()
            .status,
        RewardVoteCursorCommitStatus::Applied
    );

    let canonical = vote_rlp_for([22; 32], 13, 1, 3, NODE_SECRET_TWO);
    let weighted = build_weighted_pbft_vote_payload(&canonical, 9).unwrap();
    let inspection = inspect_restored_weighted_vote(&weighted.vote_rlp).unwrap();
    runtime
        .verified_votes_mut()
        .add_verified_vote(
            VerifiedVote::new(
                inspection.vote_hash,
                inspection.block_hash,
                inspection.recovered_voter,
                inspection.period,
                inspection.round,
                inspection.step,
                inspection.vote_type,
                inspection.embedded_weight,
            )
            .unwrap(),
            None,
        )
        .unwrap();
    runtime.payloads.insert(
        weighted.hash,
        PbftVoteRuntimePayload {
            slashing: build_slashing_pbft_vote_payload(&canonical).unwrap(),
            weighted: weighted.clone(),
        },
    );
    assert!(
        runtime
            .verified_votes_mut()
            .insert_two_t_plus_one_voted_block(
                13,
                1,
                TwoTPlusOneVotedBlockType::CertVotedBlock,
                [22; 32].into(),
                3,
            )
            .round_found
    );
    let second_bundle = build_weighted_pbft_vote_bundle(&[weighted]).unwrap();
    storage
        .pbft()
        .replace_two_t_plus_one_votes(1, &second_bundle)
        .unwrap();
    let second = RewardVoteCursor {
        period: 13,
        round: 1,
        step: 3,
        block_hash: [22; 32].into(),
    };

    let reused = runtime
        .commit_reward_vote_cursor(&storage, second, generation_one)
        .unwrap();
    assert_eq!(reused.status, RewardVoteCursorCommitStatus::Rejected);
    assert_eq!(
        reused.error_code,
        "PBFT_REWARD_CURSOR_RESET_GENERATION_CONSUMED"
    );
    assert_eq!(runtime.reward_vote_cursor(), Some(first));

    let generation_two = {
        let guard = storage.lock_extra_reward_votes().unwrap();
        let mut batch = storage.create_write_batch();
        storage
            .pbft()
            .write_finalized_reward_vote_cursor_in_batch(
                &mut batch,
                rustaxa_storage::StoredFinalizedRewardVoteCursor {
                    period: second.period,
                    round: second.round,
                    step: second.step,
                    block_hash: second.block_hash,
                    votes_bundle_rlp: second_bundle,
                },
            )
            .unwrap();
        guard.commit_reset_batch(batch, false).unwrap()
    };
    assert_eq!(
        runtime
            .commit_reward_vote_cursor(&storage, second, generation_two)
            .unwrap()
            .status,
        RewardVoteCursorCommitStatus::Applied
    );
    assert_eq!(runtime.reward_vote_cursor(), Some(second));

    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}
