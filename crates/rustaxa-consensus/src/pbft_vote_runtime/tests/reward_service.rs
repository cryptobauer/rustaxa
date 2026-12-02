//! Checks serialized reward reset and live publication.

use super::*;

#[test]
fn verified_votes_service_owns_reward_reset_storage_and_live_publication() {
    let path = crate::test_paths::new_path("rustaxa_reward_reset_service");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let block_hash = [0x61; 32];
    let first = vote_rlp_from_secret(block_hash, 3, NODE_SECRET);
    let second = vote_rlp_from_secret(block_hash, 3, NODE_SECRET_TWO);
    let first_validation = validation(&first);
    let second_validation = validation(&second);
    let mut runtime = PbftVoteAdmissionRuntime::new();
    runtime
        .admit_validated_vote(&first, &first_validation, flags(), context(Some(80)))
        .unwrap();
    runtime
        .admit_validated_vote(&second, &second_validation, flags(), context(Some(80)))
        .unwrap();
    storage
        .pbft()
        .write_extra_reward_vote(H256::from_low_u64_be(701), &[0x01])
        .unwrap();
    let service = PbftVerifiedVotesService::from_runtime(storage.clone(), runtime);
    let cursor = RewardVoteCursor {
        period: 12,
        round: 2,
        step: 3,
        block_hash: H256::from(block_hash),
    };
    let prepare_request = RewardVoteResetPrepareRequest {
        requested: true,
        cursor,
    };

    let stage = service
        .prepare_reward_votes_reset_stage(prepare_request)
        .unwrap();
    assert_eq!(stage.stage, 4);
    assert!(stage.has_reward_votes_reset);
    assert!(!stage.reward_votes_bundle_rlp.is_empty());
    let mismatched = RewardVoteResetPrepareRequest {
        cursor: RewardVoteCursor {
            block_hash: H256::from([0x62; 32]),
            ..cursor
        },
        ..prepare_request
    };
    assert!(
        service
            .prepare_reward_votes_reset_stage(mismatched)
            .unwrap_err()
            .to_string()
            .contains("PBFT_REWARD_VOTES_RESET_CERT_IDENTITY_MISMATCH")
    );

    let applied = service
        .apply_reward_votes_reset(RewardVoteResetApplyRequest {
            period: cursor.period,
            round: cursor.round,
            step: cursor.step,
            block_hash: cursor.block_hash,
            sync: false,
        })
        .unwrap();
    assert_eq!(applied.status, PbftFinalizedPeriodApplyStatus::Applied);
    assert_ne!(applied.reward_votes_reset_generation, 0);
    assert!(
        storage
            .pbft()
            .extra_reward_vote_hashes()
            .unwrap()
            .is_empty()
    );

    let snapshot = service.current_reward_vote_snapshot().unwrap();
    assert!(snapshot.cursor.found);
    assert_eq!(snapshot.cursor.period, cursor.period);
    assert_eq!(snapshot.cursor.round, cursor.round);
    assert_eq!(snapshot.cursor.step, cursor.step);
    assert_eq!(snapshot.cursor.block_hash, cursor.block_hash);
    assert_eq!(snapshot.records.len(), 2);
    assert_eq!(
        service
            .commit_reward_vote_cursor(RewardVoteCursorCommitRequest {
                cursor,
                reset_generation: applied.reward_votes_reset_generation,
            })
            .unwrap()
            .status,
        RewardVoteCursorCommitStatus::AlreadyCurrent
    );
    let repeated = service
        .apply_reward_votes_reset(RewardVoteResetApplyRequest {
            period: cursor.period,
            round: cursor.round,
            step: cursor.step,
            block_hash: cursor.block_hash,
            sync: false,
        })
        .unwrap();
    assert_eq!(
        repeated.status,
        PbftFinalizedPeriodApplyStatus::AlreadyAppliedSameValues
    );
    assert!(repeated.reward_votes_reset_generation > applied.reward_votes_reset_generation);

    {
        let mut runtime = service.lock().unwrap();
        for (period, round, alternative_hash, secret) in [
            (11, 1, [0x51; 32], NODE_SECRET),
            (12, 1, [0x52; 32], NODE_SECRET_TWO),
        ] {
            let canonical = vote_rlp_for(alternative_hash, period, round, 3, secret);
            let inspection = validation(&canonical);
            let weighted =
                build_weighted_pbft_vote_payload(&canonical, inspection.calculated_weight).unwrap();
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
                        inspection.calculated_weight,
                    )
                    .unwrap(),
                    None,
                )
                .unwrap();
            runtime.payloads.insert(
                weighted.hash,
                PbftVoteRuntimePayload {
                    slashing: build_slashing_pbft_vote_payload(&canonical).unwrap(),
                    weighted,
                },
            );
            assert!(
                runtime
                    .verified_votes_mut()
                    .insert_two_t_plus_one_voted_block(
                        period,
                        round,
                        TwoTPlusOneVotedBlockType::CertVotedBlock,
                        H256::from(alternative_hash),
                        3,
                    )
                    .round_found
            );
        }
    }
    let durable_before_rejections = storage.pbft().finalized_reward_vote_cursor().unwrap();
    let bundle_before_rejections = storage
        .get_raw(Column::LatestRoundTwoTPlusOneVotes, &[1])
        .unwrap();
    let generation_before_rejections = storage.extra_reward_votes_reset_generation();
    for rejected_cursor in [
        RewardVoteCursor {
            period: 11,
            round: 1,
            step: 3,
            block_hash: H256::from([0x51; 32]),
        },
        RewardVoteCursor {
            period: 12,
            round: 1,
            step: 3,
            block_hash: H256::from([0x52; 32]),
        },
    ] {
        assert!(
            service
                .apply_reward_votes_reset(RewardVoteResetApplyRequest {
                    period: rejected_cursor.period,
                    round: rejected_cursor.round,
                    step: rejected_cursor.step,
                    block_hash: rejected_cursor.block_hash,
                    sync: false,
                })
                .unwrap_err()
                .to_string()
                .contains("PBFT_REWARD_CURSOR_NOT_MONOTONIC")
        );
        assert_eq!(
            storage.extra_reward_votes_reset_generation(),
            generation_before_rejections
        );
        assert_eq!(
            storage.pbft().finalized_reward_vote_cursor().unwrap(),
            durable_before_rejections
        );
        assert_eq!(
            storage
                .get_raw(Column::LatestRoundTwoTPlusOneVotes, &[1],)
                .unwrap(),
            bundle_before_rejections
        );
        assert_eq!(
            service.reward_vote_cursor_snapshot().unwrap(),
            snapshot.cursor
        );
    }

    drop(service);
    let restarted = PbftVerifiedVotesService::restore(storage.clone()).unwrap();
    assert_eq!(
        restarted.reward_vote_cursor_snapshot().unwrap(),
        snapshot.cursor
    );
    assert_eq!(
        restarted.current_reward_vote_snapshot().unwrap().records,
        snapshot.records
    );

    drop(restarted);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}
