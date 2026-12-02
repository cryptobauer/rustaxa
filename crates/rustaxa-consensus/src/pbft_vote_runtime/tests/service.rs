//! Checks clone, query, and persistence operations in the vote service.

use super::*;

#[test]
fn verified_votes_service_restores_from_storage_and_survives_runtime_clones() {
    let path = crate::test_paths::new_path("rustaxa_verified_votes_service_restore");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let canonical = vote_rlp([20; 32], 3);
    let weighted = build_weighted_pbft_vote_payload(&canonical, 7).unwrap();
    storage
        .pbft()
        .write_own_verified_vote(weighted.hash, &weighted.vote_rlp)
        .unwrap();
    storage
        .pbft()
        .write_extra_reward_vote(weighted.hash, &weighted.vote_rlp)
        .unwrap();

    let service = PbftVerifiedVotesService::restore(storage.clone()).unwrap();
    {
        let runtime = service.lock().unwrap();
        assert_eq!(runtime.verified_votes().size(), 1);
        assert_eq!(runtime.current_reward_vote_payloads().unwrap(), Vec::new());
    }

    let clone = service.clone();
    drop(service);
    let runtime = clone.lock().unwrap();
    assert_eq!(
        runtime.weighted_payload(weighted.hash),
        Some(&PbftVotePayloadRecord {
            hash: weighted.hash,
            vote_rlp: weighted.vote_rlp.clone(),
        })
    );
    drop(runtime);
    drop(storage);
    let storage_ref = &clone;
    assert_eq!(
        storage_ref
            .storage()
            .period()
            .by_pbft_hash(H256::zero())
            .unwrap(),
        None
    );

    drop(clone);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn verified_votes_service_lock_shares_state_across_clones() {
    let path = crate::test_paths::new_path("rustaxa_verified_votes_service_lock");
    let service = PbftVerifiedVotesService::from_runtime(
        Arc::new(Storage::new(Config::new(path.clone())).unwrap()),
        PbftVoteAdmissionRuntime::new(),
    );
    let service_a = service.clone();
    let service_b = service.clone();

    let first_vote = vote_rlp([30; 32], 3);
    let first_validation = validation(&first_vote);
    {
        let mut runtime = service_a.lock().unwrap();
        runtime
            .admit_validated_vote(&first_vote, &first_validation, flags(), context(Some(80)))
            .unwrap();
        assert_eq!(runtime.verified_votes().size(), 1);
        runtime.reward_vote_cursor = Some(RewardVoteCursor {
            period: first_validation.period,
            round: first_validation.round,
            step: first_validation.step,
            block_hash: first_validation.block_hash,
        });
    }

    {
        let runtime = service_b.lock().unwrap();
        assert_eq!(runtime.verified_votes().size(), 1);
        assert!(runtime.replay_contains(first_validation.vote_hash));
        assert_eq!(
            runtime.reward_vote_cursor,
            Some(RewardVoteCursor {
                period: first_validation.period,
                round: first_validation.round,
                step: first_validation.step,
                block_hash: first_validation.block_hash,
            })
        );
    }

    let runtime = service.lock().unwrap();
    assert_eq!(runtime.verified_votes().size(), 1);
    assert!(runtime.replay_contains(first_validation.vote_hash));
    drop(runtime);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn verified_votes_service_rejects_malformed_durable_rows_before_publication() {
    let path = crate::test_paths::new_path("rustaxa_verified_votes_service_malformed");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    storage
        .pbft()
        .write_own_verified_vote(H256::from_low_u64_be(1), &[0x01])
        .unwrap();

    let _error = PbftVerifiedVotesService::restore(storage.clone())
        .err()
        .expect("malformed durable vote must prevent service publication");

    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn verified_votes_service_owns_access_queries_bundles_and_cleanup() {
    let path = crate::test_paths::new_path("rustaxa_verified_access");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let block_hash = [0x71; 32];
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
    let service = PbftVerifiedVotesService::from_runtime(storage.clone(), runtime);

    assert_eq!(service.verified_votes_size().unwrap(), 2);
    assert!(
        service
            .verified_votes_replay_contains(first_validation.vote_hash)
            .unwrap()
    );
    let extra_hash = H256::from([0x72; 32]);
    assert!(service.verified_votes_replay_insert(extra_hash).unwrap());
    assert!(!service.verified_votes_replay_insert(extra_hash).unwrap());

    let mapping = service
        .verified_votes_get_two_t_plus_one_voted_block(
            12,
            2,
            TwoTPlusOneVotedBlockType::CertVotedBlock,
        )
        .unwrap()
        .unwrap();
    assert_eq!(mapping.block_hash, H256::from(block_hash));
    assert_eq!(mapping.step, 3);
    let payloads = service
        .verified_votes_get_two_t_plus_one_voted_block_payloads(
            12,
            2,
            TwoTPlusOneVotedBlockType::CertVotedBlock,
        )
        .unwrap()
        .unwrap();
    assert_eq!(payloads.votes.len(), 2);
    let requested_hashes = payloads
        .votes
        .iter()
        .map(|vote| vote.hash)
        .collect::<Vec<_>>();
    let built = service
        .verified_votes_build_optimized_votes_bundle_egress(PbftOptimizedVoteBundleBuildRequest {
            kind: TwoTPlusOneVotedBlockType::CertVotedBlock,
            block_hash: mapping.block_hash,
            period: 12,
            round: 2,
            step: mapping.step,
            vote_hashes: requested_hashes.clone(),
        })
        .unwrap();
    assert_eq!(built.status, VerifiedVoteOptimizedBundleStatus::Ready);
    assert_eq!(built.vote_hashes, requested_hashes);
    assert!(!built.votes_bundle_rlp.is_empty());
    let mut reversed_hashes = requested_hashes.clone();
    reversed_hashes.reverse();
    assert_eq!(
        service
            .verified_votes_build_optimized_votes_bundle_egress(
                PbftOptimizedVoteBundleBuildRequest {
                    kind: TwoTPlusOneVotedBlockType::CertVotedBlock,
                    block_hash: mapping.block_hash,
                    period: 12,
                    round: 2,
                    step: mapping.step,
                    vote_hashes: reversed_hashes,
                },
            )
            .unwrap()
            .status,
        VerifiedVoteOptimizedBundleStatus::OrderMismatch
    );
    assert_eq!(
        service
            .verified_votes_build_optimized_votes_bundle_egress(
                PbftOptimizedVoteBundleBuildRequest {
                    kind: TwoTPlusOneVotedBlockType::CertVotedBlock,
                    block_hash: H256::zero(),
                    period: 12,
                    round: 2,
                    step: mapping.step,
                    vote_hashes: requested_hashes.clone(),
                },
            )
            .unwrap()
            .status,
        VerifiedVoteOptimizedBundleStatus::MappingMismatch
    );
    let next_plan = service
        .verified_votes_plan_next_votes_bundle_egress(12, 2)
        .unwrap();
    assert_eq!(
        next_plan.next_votes.status,
        VerifiedVoteOptimizedBundleStatus::NotFound
    );
    assert_eq!(next_plan.next_votes.period, 12);
    assert_eq!(next_plan.next_votes.round, 2);
    assert!(next_plan.next_votes.plan.is_none());
    assert_eq!(next_plan.next_null_votes.period, 12);
    assert_eq!(next_plan.next_null_votes.round, 2);
    let next_payloads = service
        .verified_votes_build_next_votes_bundle_egress(12, 2)
        .unwrap();
    assert!(next_payloads.next_votes_bundle_rlp.is_empty());
    assert!(next_payloads.next_null_votes_bundle_rlp.is_empty());

    let snapshot = service.verified_votes_state_snapshot().unwrap();
    assert_eq!(snapshot.votes.len(), 2);
    let step = service
        .verified_votes_step_payloads(12, 2, 3)
        .unwrap()
        .unwrap();
    assert_eq!(step.len(), 1);
    assert_eq!(step[0].votes.len(), 2);
    assert!(
        service
            .verified_votes_step_payloads(12, 2, 99)
            .unwrap()
            .is_none()
    );

    service.verified_votes_cleanup_votes_by_period(13).unwrap();
    assert_eq!(service.verified_votes_size().unwrap(), 0);
    assert!(
        service
            .verified_votes_state_snapshot()
            .unwrap()
            .votes
            .is_empty()
    );

    drop(service);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn verified_votes_direct_persistence_waits_for_runtime_serialization() {
    use std::sync::mpsc;
    use std::time::Duration;

    let path = crate::test_paths::new_path("rustaxa_verified_persist_lock");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let service =
        PbftVerifiedVotesService::from_runtime(storage.clone(), PbftVoteAdmissionRuntime::new());
    let guard = service.lock().unwrap();
    let worker = service.clone();
    let (started_tx, started_rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel();
    let thread = std::thread::spawn(move || {
        started_tx.send(()).unwrap();
        let result = worker
            .verified_votes_persist_pbft_vote_progress(
                PbftVerifiedVoteProgressPersistenceWrite::default(),
            )
            .unwrap();
        done_tx.send(result).unwrap();
    });
    started_rx.recv().unwrap();
    assert!(done_rx.recv_timeout(Duration::from_millis(50)).is_err());
    drop(guard);
    assert_eq!(
        done_rx.recv_timeout(Duration::from_secs(2)).unwrap().status,
        PbftVotePersistenceStatus::Applied
    );
    thread.join().unwrap();

    drop(service);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn verified_votes_service_validates_saves_reads_and_clears_own_votes() {
    let path = crate::test_paths::new_path("rustaxa_verified_own_votes");
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let service =
        PbftVerifiedVotesService::from_runtime(storage.clone(), PbftVoteAdmissionRuntime::new());
    let first_canonical = vote_rlp_from_secret([0x81; 32], 3, NODE_SECRET);
    let second_canonical = vote_rlp_from_secret([0x82; 32], 3, NODE_SECRET_TWO);
    for (canonical, weight) in [(&second_canonical, 5), (&first_canonical, 4)] {
        assert_eq!(
            service
                .verified_votes_save_own_verified_vote(canonical, weight)
                .unwrap()
                .status,
            PbftVotePersistenceStatus::Applied
        );
    }
    let records = service.verified_votes_own_vote_records().unwrap();
    assert_eq!(records.len(), 2);
    assert!(records.windows(2).all(|pair| pair[0].hash < pair[1].hash));

    assert!(
        service
            .verified_votes_save_own_verified_vote(&first_canonical, 0)
            .unwrap_err()
            .to_string()
            .contains("non-zero weight")
    );
    assert_eq!(
        service
            .verified_votes_clear_own_verified_votes()
            .unwrap()
            .status,
        PbftVotePersistenceStatus::Applied
    );
    assert!(
        service
            .verified_votes_own_vote_records()
            .unwrap()
            .is_empty()
    );

    drop(service);
    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}
