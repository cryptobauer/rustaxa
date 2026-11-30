//! Checks payload queries, replay, thresholds, and cleanup.

use super::*;

#[test]
fn runtime_owns_replay_cache_and_thresholds() {
    let mut runtime = PbftVoteAdmissionRuntime::new_with_replay_cache(1, 1);
    let first_hash = H256::from_low_u64_be(1);
    let second_hash = H256::from_low_u64_be(2);

    assert!(runtime.replay_insert(first_hash));
    assert!(!runtime.replay_insert(first_hash));
    assert!(runtime.replay_contains(first_hash));
    assert!(runtime.replay_insert(second_hash));
    assert!(!runtime.replay_contains(first_hash));
    assert!(runtime.replay_contains(second_hash));

    let plan = runtime.plan_two_t_plus_one_threshold(threshold_fact(true));
    assert!(plan.has_threshold);

    let cached = runtime.plan_two_t_plus_one_threshold(threshold_fact(false));
    assert!(cached.cache_hit);
    assert_eq!(cached.threshold, plan.threshold);
}

#[test]
fn zero_capacity_replay_reports_each_insert_before_eviction() {
    let mut runtime = PbftVoteAdmissionRuntime::new_with_replay_cache(0, 1);
    let vote = validation(&vote_rlp_for([0x41; 32], 11, 2, 3, NODE_SECRET));
    for _ in 0..2 {
        let replay = runtime.record_validation_replay(&vote);
        assert!(replay.should_mark);
        assert!(replay.inserted);
        assert!(!replay.already_present);
        assert!(!runtime.replay_contains(vote.vote_hash));
    }
}

#[test]
fn runtime_cleanup_plan_counts_and_directly_prunes_stale_payloads() {
    let old = vote_rlp_for([0x41; 32], 11, 2, 3, NODE_SECRET);
    let kept = vote_rlp_for([0x42; 32], 12, 2, 3, NODE_SECRET_TWO);
    let old_validation = validation(&old);
    let kept_validation = validation(&kept);
    let mut runtime = PbftVoteAdmissionRuntime::new();

    let mut old_context = context(Some(100));
    old_context.current_period = 11;
    runtime
        .admit_validated_vote(&old, &old_validation, flags(), old_context)
        .unwrap();
    runtime
        .admit_validated_vote(&kept, &kept_validation, flags(), context(Some(100)))
        .unwrap();

    let plan = runtime.plan_cleanup_votes_by_period(12);
    assert_eq!(plan.first_period_to_keep(), 12);
    assert_eq!(plan.periods_removed(), 1);
    assert_eq!(plan.votes_removed(), 1);
    assert_eq!(plan.payloads_removed(), 1);
    assert!(runtime.weighted_payload(old_validation.vote_hash).is_some());
    assert!(
        runtime
            .weighted_payload(kept_validation.vote_hash)
            .is_some()
    );

    runtime.apply_cleanup_votes_by_period(&plan);
    assert!(runtime.weighted_payload(old_validation.vote_hash).is_none());
    assert!(
        runtime
            .weighted_payload(kept_validation.vote_hash)
            .is_some()
    );
    assert_eq!(runtime.verified_votes().size(), 1);
}

#[test]
fn runtime_builds_two_t_plus_one_bundle_from_retained_payloads() {
    let mut runtime = PbftVoteAdmissionRuntime::new();
    let first = vote_rlp([2; 32], 3);
    let second = vote_rlp_from_secret([2; 32], 3, NODE_SECRET_TWO);
    let first_validation = validation(&first);
    let second_validation = validation(&second);

    runtime
        .admit_validated_vote(&first, &first_validation, flags(), context(Some(80)))
        .unwrap();
    let outcome = runtime
        .admit_validated_vote(&second, &second_validation, flags(), context(Some(80)))
        .unwrap();

    let bundle = outcome.two_t_plus_one_bundle.unwrap();
    assert_eq!(bundle.votes_count, 2);
    assert!(!bundle.votes_bundle_rlp.is_empty());

    let payloads = runtime
        .two_t_plus_one_weighted_payloads(12, 2, TwoTPlusOneVotedBlockType::CertVotedBlock)
        .unwrap()
        .expect("cert mapping is retained");
    assert_eq!(payloads.len(), 2);
    let payload_hashes = payloads
        .into_iter()
        .map(|payload| payload.hash)
        .collect::<Vec<_>>();
    assert!(payload_hashes.contains(&first_validation.vote_hash));
    assert!(payload_hashes.contains(&second_validation.vote_hash));
    assert!(
        runtime
            .two_t_plus_one_weighted_payloads(12, 3, TwoTPlusOneVotedBlockType::CertVotedBlock)
            .unwrap()
            .is_none()
    );
}

#[test]
fn service_persists_vote_progress_from_native_payload_identities() {
    let path = crate::test_paths::new_path("rustaxa_vote_progress_identity");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let mut runtime = PbftVoteAdmissionRuntime::new();
    let first = vote_rlp([2; 32], 3);
    let second = vote_rlp_from_secret([2; 32], 3, NODE_SECRET_TWO);
    let first_validation = validation(&first);
    let second_validation = validation(&second);
    runtime
        .admit_validated_vote(&first, &first_validation, flags(), context(Some(80)))
        .unwrap();
    runtime
        .admit_validated_vote(&second, &second_validation, flags(), context(Some(80)))
        .unwrap();
    let service = PbftVerifiedVotesService::from_runtime(storage.clone(), runtime);

    let mismatch = service
        .verified_votes_persist_pbft_vote_progress(PbftVerifiedVoteProgressPersistenceWrite {
            extra_reward_vote_hash: Some(first_validation.vote_hash),
            two_t_plus_one_bundle: Some(PbftVerifiedVoteProgressBundle {
                kind: TwoTPlusOneVotedBlockType::CertVotedBlock,
                period: 12,
                round: 2,
                step: 4,
                block_hash: H256::from([2; 32]),
            }),
        })
        .unwrap_err();
    assert!(
        mismatch
            .to_string()
            .contains("PBFT_VOTE_PROGRESS_TWO_T_PLUS_ONE_IDENTITY_MISMATCH")
    );
    assert!(storage.pbft().reward_votes_rlp().unwrap().is_empty());
    assert!(
        storage
            .pbft()
            .all_two_t_plus_one_votes_rlp()
            .unwrap()
            .is_empty()
    );

    let result = service
        .verified_votes_persist_pbft_vote_progress(PbftVerifiedVoteProgressPersistenceWrite {
            extra_reward_vote_hash: Some(first_validation.vote_hash),
            two_t_plus_one_bundle: Some(PbftVerifiedVoteProgressBundle {
                kind: TwoTPlusOneVotedBlockType::CertVotedBlock,
                period: 12,
                round: 2,
                step: 3,
                block_hash: H256::from([2; 32]),
            }),
        })
        .unwrap();

    assert_eq!(result.status, PbftVotePersistenceStatus::Applied);
    assert_eq!(result.applied_writes, 2);
    assert_eq!(storage.pbft().reward_votes_rlp().unwrap().len(), 1);
    assert_eq!(
        storage.pbft().all_two_t_plus_one_votes_rlp().unwrap().len(),
        2
    );

    drop(service);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn stale_reward_eligibility_uses_cursor_and_saturating_round_window() {
    let persists_extra_reward =
        |cursor: Option<RewardVoteCursor>,
         vote: Vec<u8>,
         mutate_validation: fn(&mut PbftCanonicalVoteValidation)| {
            let mut runtime = PbftVoteAdmissionRuntime::new();
            runtime.reward_vote_cursor = cursor;
            let mut vote_validation = validation(&vote);
            mutate_validation(&mut vote_validation);
            let outcome = runtime
                .admit_validated_vote(&vote, &vote_validation, flags(), context(None))
                .unwrap();
            outcome.execution.as_ref().is_some_and(|execution| {
            execution
                .pipeline_step
                .progress_plan
                .intents
                .iter()
                .any(|intent| {
                    matches!(
                        intent,
                        crate::pbft_vote_progress::PbftVoteProgressIntent::PersistExtraRewardVote { .. }
                    )
                })
        })
        };
    let unchanged = |_: &mut PbftCanonicalVoteValidation| {};
    let block_hash = [12; 32];
    let cursor = RewardVoteCursor {
        period: 11,
        round: 20,
        step: 3,
        block_hash: block_hash.into(),
    };

    assert!(!persists_extra_reward(
        None,
        vote_rlp_for(block_hash, 11, 20, 3, NODE_SECRET),
        unchanged,
    ));
    assert!(!persists_extra_reward(
        Some(cursor),
        vote_rlp_for(block_hash, 11, 20, 3, NODE_SECRET),
        |validation| validation.vote_type = PbftVoteType::Soft,
    ));
    assert!(!persists_extra_reward(
        Some(cursor),
        vote_rlp_for(block_hash, 10, 20, 3, NODE_SECRET),
        unchanged,
    ));
    assert!(!persists_extra_reward(
        Some(cursor),
        vote_rlp_for([13; 32], 11, 20, 3, NODE_SECRET),
        unchanged,
    ));
    assert!(persists_extra_reward(
        Some(cursor),
        vote_rlp_for(block_hash, 11, 120, 3, NODE_SECRET),
        unchanged,
    ));
    assert!(!persists_extra_reward(
        Some(cursor),
        vote_rlp_for(block_hash, 11, 121, 3, NODE_SECRET),
        unchanged,
    ));

    let saturating_cursor = RewardVoteCursor {
        period: 11,
        round: u64::MAX - 50,
        step: 3,
        block_hash: block_hash.into(),
    };
    assert!(persists_extra_reward(
        Some(saturating_cursor),
        vote_rlp_for(block_hash, 11, u64::MAX, 3, NODE_SECRET),
        unchanged,
    ));
}
