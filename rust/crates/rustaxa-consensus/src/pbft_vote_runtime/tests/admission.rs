//! Checks vote admission, persistence rollback, and slashing payloads.

use super::*;

#[test]
fn unavailable_stake_keeps_signed_vote_retryable() {
    let bytes = vote_rlp([0x41; 32], 3);
    let mut runtime = PbftVoteAdmissionRuntime::new();
    let retry = |runtime: &mut PbftVoteAdmissionRuntime,
                 validation: &PbftCanonicalVoteValidation| {
        runtime
            .admit_validated_vote_transactional(&bytes, validation, flags(), context(None), |_| {
                panic!("no persistence intent")
            })
            .unwrap()
    };
    for voter_ready in [false, true] {
        let unavailable = validate_canonical_pbft_vote(
            &bytes,
            PbftVoteValidationExternalFacts {
                future_dpos_state: true,
                voter_dpos_ready: voter_ready,
                total_dpos_ready: false,
                ..validation_facts()
            },
        )
        .unwrap();
        assert_eq!(
            unavailable.status,
            crate::pbft_vote_validation::PbftVoteValidationStatus::FutureDposState
        );
        let result = retry(&mut runtime, &unavailable);
        assert!(!result.outcome.replay.should_mark);
        assert!(!runtime.replay_contains(unavailable.vote_hash));
        assert!(runtime.weighted_payload(unavailable.vote_hash).is_none());
        assert_eq!(runtime.verified_votes().size(), 0);
    }
    let accepted = validation(&bytes);
    let result = retry(&mut runtime, &accepted);
    assert!(result.outcome.replay.inserted);
    assert!(runtime.verified_votes().vote_in_verified_map(
        accepted.period,
        accepted.round,
        accepted.step,
        accepted.block_hash,
        accepted.vote_hash
    ));
    assert!(runtime.weighted_payload(accepted.vote_hash).is_some());
}

#[test]
fn runtime_admits_vote_and_retains_payloads() {
    let rlp = vote_rlp([1; 32], 3);
    let validation = validation(&rlp);
    let mut runtime = PbftVoteAdmissionRuntime::new();

    let outcome = runtime
        .admit_validated_vote(&rlp, &validation, flags(), context(Some(50)))
        .unwrap();

    assert!(
        outcome
            .execution
            .unwrap()
            .pipeline_step
            .progress_plan
            .status
            == crate::pbft_vote_progress::PbftVoteProgressStatus::Accepted
    );
    assert!(outcome.storage_vote.is_some());
    assert!(runtime.weighted_payload(validation.vote_hash).is_some());
    assert!(runtime.slashing_payload(validation.vote_hash).is_some());
    assert!(runtime.replay_contains(validation.vote_hash));

    let payloads = runtime.weighted_payloads();
    assert_eq!(payloads.len(), 1);
    assert_eq!(payloads[0].hash, validation.vote_hash);
    assert!(!payloads[0].vote_rlp.is_empty());
}

#[test]
fn transactional_admission_publishes_no_write_without_calling_persistence() {
    let rlp = vote_rlp([0x31; 32], 3);
    let validation = validation(&rlp);
    let mut runtime = PbftVoteAdmissionRuntime::new();

    let transaction = runtime
        .admit_validated_vote_transactional(&rlp, &validation, flags(), context(Some(50)), |_| {
            panic!("no-write admission must not invoke persistence")
        })
        .unwrap();

    assert!(transaction.transition_published);
    assert!(!transaction.persistence_required);
    assert_eq!(
        transaction.persistence_status,
        PbftVoteAdmissionPersistenceStatus::NotRequired
    );
    assert_eq!(transaction.persistence_applied_writes, 0);
    assert!(runtime.replay_contains(validation.vote_hash));
    assert!(runtime.weighted_payload(validation.vote_hash).is_some());
}

#[test]
fn local_vote_transaction_always_persists_own_row_before_publication() {
    let rlp = vote_rlp([0x34; 32], 3);
    let validation = validation(&rlp);
    let own_vote = PbftVoteStorageRecord {
        hash: validation.vote_hash,
        vote_rlp: build_weighted_pbft_vote_payload(&rlp, validation.calculated_weight)
            .unwrap()
            .vote_rlp,
    };
    let mut runtime = PbftVoteAdmissionRuntime::new();

    let transaction = runtime
        .admit_validated_local_vote_transactional(
            &rlp,
            &validation,
            flags(),
            context(Some(50)),
            own_vote.clone(),
            |write| {
                assert_eq!(write.own_vote, own_vote);
                assert_eq!(write.progress, PbftVoteProgressPersistenceWrite::default());
                Ok(PbftVotePersistenceResult {
                    status: PbftVotePersistenceStatus::Applied,
                    applied_writes: 1,
                    error_code: String::new(),
                })
            },
        )
        .unwrap();

    assert!(transaction.persistence_required);
    assert_eq!(
        transaction.persistence_status,
        PbftVoteAdmissionPersistenceStatus::Applied
    );
    assert_eq!(transaction.persistence_applied_writes, 1);
    assert!(transaction.transition_published);
    assert!(runtime.replay_contains(validation.vote_hash));
    assert!(runtime.weighted_payload(validation.vote_hash).is_some());
}

#[test]
fn local_vote_persistence_failure_restores_admission_and_retained_payload() {
    let rlp = vote_rlp([0x35; 32], 3);
    let validation = validation(&rlp);
    let own_vote = PbftVoteStorageRecord {
        hash: validation.vote_hash,
        vote_rlp: build_weighted_pbft_vote_payload(&rlp, validation.calculated_weight)
            .unwrap()
            .vote_rlp,
    };
    let mut runtime = PbftVoteAdmissionRuntime::new();

    let transaction = runtime
        .admit_validated_local_vote_transactional(
            &rlp,
            &validation,
            flags(),
            context(Some(50)),
            own_vote,
            |_| {
                Ok(PbftVotePersistenceResult {
                    status: PbftVotePersistenceStatus::Rejected,
                    applied_writes: 0,
                    error_code: "TEST_LOCAL_VOTE_BATCH_REJECTED".to_owned(),
                })
            },
        )
        .unwrap();

    assert!(!transaction.transition_published);
    assert_eq!(
        transaction.persistence_status,
        PbftVoteAdmissionPersistenceStatus::Rejected
    );
    assert_eq!(
        transaction.persistence_error_code,
        "TEST_LOCAL_VOTE_BATCH_REJECTED"
    );
    assert!(!runtime.replay_contains(validation.vote_hash));
    assert!(runtime.weighted_payload(validation.vote_hash).is_none());
    assert_eq!(runtime.verified_votes().size(), 0);
}

#[test]
fn transactional_admission_rejection_restores_fifo_state_and_allows_retry() {
    let mut runtime = PbftVoteAdmissionRuntime::new();
    let first = vote_rlp([0x32; 32], 3);
    let first_validation = validation(&first);
    runtime
        .admit_validated_vote(&first, &first_validation, flags(), context(Some(80)))
        .unwrap();
    runtime.reward_vote_cursor = Some(RewardVoteCursor {
        period: 12,
        round: 2,
        step: 3,
        block_hash: H256::from([0x32; 32]),
    });
    runtime.replay_cache = PbftVoteReplayCache::new(2, 1);
    let oldest = H256::from_low_u64_be(101);
    let newest = H256::from_low_u64_be(102);
    assert!(runtime.replay_insert(oldest));
    assert!(runtime.replay_insert(newest));

    let rlp = vote_rlp_from_secret([0x32; 32], 3, NODE_SECRET_TWO);
    let validation = validation(&rlp);
    let mut persistence_context = context(Some(80));
    persistence_context.current_period = 13;
    let rejected = runtime
        .admit_validated_vote_transactional(
            &rlp,
            &validation,
            stale_reward_flags(),
            persistence_context,
            |write| {
                assert!(write.extra_reward_vote.is_some());
                Ok(PbftVotePersistenceResult {
                    status: PbftVotePersistenceStatus::Rejected,
                    applied_writes: 0,
                    error_code: "TEST_PERSISTENCE_REJECTED".to_owned(),
                })
            },
        )
        .unwrap();

    assert!(rejected.persistence_required);
    assert_eq!(
        rejected.persistence_status,
        PbftVoteAdmissionPersistenceStatus::Rejected
    );
    assert!(!rejected.transition_published);
    assert_eq!(rejected.persistence_applied_writes, 0);
    assert_eq!(rejected.persistence_error_code, "TEST_PERSISTENCE_REJECTED");
    assert!(runtime.replay_contains(oldest));
    assert!(runtime.replay_contains(newest));
    assert!(!runtime.replay_contains(validation.vote_hash));
    assert!(runtime.weighted_payload(validation.vote_hash).is_none());
    assert_eq!(runtime.verified_votes().size(), 1);

    let retried = runtime
        .admit_validated_vote_transactional(
            &rlp,
            &validation,
            stale_reward_flags(),
            persistence_context,
            |write| {
                assert!(write.extra_reward_vote.is_some());
                Ok(PbftVotePersistenceResult {
                    status: PbftVotePersistenceStatus::Applied,
                    applied_writes: 1,
                    error_code: String::new(),
                })
            },
        )
        .unwrap();

    assert!(retried.transition_published);
    assert_eq!(
        retried.persistence_status,
        PbftVoteAdmissionPersistenceStatus::Applied
    );
    assert_eq!(retried.persistence_applied_writes, 1);
    assert!(!runtime.replay_contains(oldest));
    assert!(runtime.replay_contains(newest));
    assert!(runtime.replay_contains(validation.vote_hash));
    assert!(runtime.weighted_payload(validation.vote_hash).is_some());
    assert_eq!(runtime.verified_votes().size(), 2);
}

#[test]
fn transactional_admission_operational_failure_is_typed_and_restores_state() {
    let first = vote_rlp([0x33; 32], 3);
    let first_validation = validation(&first);
    let rlp = vote_rlp_from_secret([0x33; 32], 3, NODE_SECRET_TWO);
    let validation = validation(&rlp);
    let mut runtime = PbftVoteAdmissionRuntime::new();
    runtime
        .admit_validated_vote(&first, &first_validation, flags(), context(Some(80)))
        .unwrap();
    runtime.reward_vote_cursor = Some(RewardVoteCursor {
        period: 12,
        round: 2,
        step: 3,
        block_hash: H256::from([0x33; 32]),
    });
    let mut persistence_context = context(Some(80));
    persistence_context.current_period = 13;

    let transaction = runtime
        .admit_validated_vote_transactional(
            &rlp,
            &validation,
            stale_reward_flags(),
            persistence_context,
            |_| Err(anyhow::anyhow!("injected storage failure")),
        )
        .unwrap();

    assert!(transaction.persistence_required);
    assert_eq!(
        transaction.persistence_status,
        PbftVoteAdmissionPersistenceStatus::Rejected
    );
    assert!(!transaction.transition_published);
    assert_eq!(
        transaction.persistence_error_code,
        "PBFT_VOTE_PERSIST_STORAGE_OR_LOCK_FAILURE"
    );
    assert!(!runtime.replay_contains(validation.vote_hash));
    assert!(runtime.weighted_payload(validation.vote_hash).is_none());
    assert_eq!(runtime.verified_votes().size(), 1);
}

#[test]
fn runtime_returns_slashing_payloads_for_conflict() {
    let mut runtime = PbftVoteAdmissionRuntime::new();
    let first = vote_rlp([4; 32], 3);
    let second = vote_rlp([5; 32], 3);
    let first_validation = validation(&first);
    let second_validation = validation(&second);

    runtime
        .admit_validated_vote(&first, &first_validation, flags(), context(Some(100)))
        .unwrap();
    let outcome = runtime
        .admit_validated_vote(&second, &second_validation, flags(), context(Some(100)))
        .unwrap();

    let slashing = outcome.slashing_payloads.unwrap();
    assert_eq!(slashing.conflicting.hash, first_validation.vote_hash);
    assert_eq!(slashing.incoming.hash, second_validation.vote_hash);
}
