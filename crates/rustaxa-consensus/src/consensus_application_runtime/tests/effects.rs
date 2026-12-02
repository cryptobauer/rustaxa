use super::*;

#[test]
fn generations_restart_and_effect_reports_are_exact() {
    let runtime = ConsensusApplicationRuntime::new(vec![identity()], 100).unwrap();
    let first = runtime.begin_run().unwrap();
    let effect = runtime.next_effect(first).unwrap();
    assert!(
        runtime
            .validate_report(
                effect,
                ConsensusEffectId {
                    generation: first,
                    sequence: effect.sequence + 1
                }
            )
            .is_err()
    );
    runtime.running.store(false, Ordering::Release);
    let second = runtime.begin_run().unwrap();
    assert_eq!(second, first + 1);
    assert!(runtime.validate_report(effect, effect).is_err());
}

#[test]
fn exhausted_runtime_identities_stay_exhausted() {
    let runtime = ConsensusApplicationRuntime::new(vec![identity()], 100).unwrap();
    let generation = runtime.begin_run().unwrap();
    runtime.sequence.store(u64::MAX - 1, Ordering::Release);
    runtime
        .operation_sequence
        .store(u64::MAX - 1, Ordering::Release);
    assert_eq!(runtime.next_effect(generation).unwrap().sequence, u64::MAX);
    assert_eq!(runtime.next_operation_effect().unwrap().sequence, u64::MAX);
    for _ in 0..2 {
        assert_eq!(
            runtime.next_effect(generation).unwrap_err().to_string(),
            "CONSENSUS_RUNTIME_EFFECT_SEQUENCE_EXHAUSTED"
        );
        assert_eq!(
            runtime.next_operation_effect().unwrap_err().to_string(),
            "CONSENSUS_OPERATION_EFFECT_SEQUENCE_EXHAUSTED"
        );
    }
    runtime.running.store(false, Ordering::Release);
    runtime.generation.store(u64::MAX, Ordering::Release);
    for _ in 0..2 {
        assert_eq!(
            runtime.begin_run().unwrap_err().to_string(),
            "CONSENSUS_RUNTIME_GENERATION_EXHAUSTED"
        );
        assert!(!runtime.running.load(Ordering::Acquire));
    }
}

#[test]
fn finalized_pillar_observer_uses_kind_three_and_is_best_effort() {
    let runtime = ConsensusApplicationRuntime::new(vec![identity()], 100).unwrap();
    let generation = runtime.begin_run().unwrap();
    let observation = PbftApplicationPillarObservation {
        block_hash: [7; 32],
        block_data_rlp: vec![0xc2, 0x80, 0x80],
    };
    for (fail, stale) in [(false, false), (true, false), (false, true)] {
        let observer = RecordingObserver {
            requests: Mutex::new(Vec::new()),
            fail,
            stale,
        };
        runtime.observe_finalized_pillar(generation, Some(&observation), &observer);
        let requests = observer.requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].kind, CONSENSUS_OBSERVATION_KIND_PILLAR_BLOCK);
        assert_eq!(requests[0].hash, observation.block_hash);
        assert_eq!(requests[0].canonical_rlp, observation.block_data_rlp);
    }
}

#[test]
fn finalized_block_observer_uses_kind_four_identity_and_is_best_effort() {
    let runtime = ConsensusApplicationRuntime::new(vec![identity()], 100).unwrap();
    let generation = runtime.begin_run().unwrap();
    let report = crate::FinalChainApplicationExecutionReport {
        period: 7u64.into(),
        block_hash: [8; 32],
        ..Default::default()
    };
    for (fail, stale) in [(false, false), (true, false), (false, true)] {
        let observer = RecordingObserver {
            requests: Mutex::new(Vec::new()),
            fail,
            stale,
        };
        runtime.observe_finalized_block(generation, &report, &observer);
        let requests = observer.requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].kind, CONSENSUS_OBSERVATION_KIND_FINALIZED_BLOCK);
        assert_eq!(requests[0].period, 7);
        assert_eq!(requests[0].hash, report.block_hash);
        assert!(requests[0].canonical_rlp.is_empty());
    }
}

#[test]
fn signing_inventory_is_public_dense_and_secret_free() {
    let runtime = ConsensusApplicationRuntime::new(vec![identity()], 1).unwrap();
    assert_eq!(runtime.signing_identities()[0].address, [1; 20]);
    let mut invalid = identity();
    invalid.wallet_index = 9;
    assert!(ConsensusApplicationRuntime::new(vec![invalid], 1).is_err());
}

#[test]
fn wait_stop_and_stale_identity_are_validated() {
    let runtime = ConsensusApplicationRuntime::new(vec![identity()], 1).unwrap();
    let generation = runtime.begin_run().unwrap();
    assert_eq!(
        runtime
            .wait_for(
                generation,
                5,
                &FakeProcess {
                    outcome: ConsensusWaitOutcome::Stopped,
                    stale: false
                },
                None,
            )
            .unwrap(),
        RuntimeWaitOutcome::Stopped
    );
    assert!(
        runtime
            .wait_for(
                generation,
                5,
                &FakeProcess {
                    outcome: ConsensusWaitOutcome::Elapsed,
                    stale: true
                },
                None,
            )
            .is_err()
    );
}

#[test]
fn signing_and_post_admission_transport_semantics_are_exact() {
    let runtime = ConsensusApplicationRuntime::new(vec![identity()], 1).unwrap();
    let generation = runtime.begin_run().unwrap();
    assert_eq!(
        runtime
            .sign_digest(generation, 0, [4; 32], &FakeSigner { succeed: true })
            .unwrap()
            .len(),
        65
    );
    assert!(
        runtime
            .sign_digest(generation, 0, [4; 32], &FakeSigner { succeed: false })
            .is_err()
    );
    let rejected = runtime
        .gossip_vote(
            generation,
            vec![1],
            Vec::new(),
            false,
            &FakeTransport {
                succeed: false,
                stale: false,
            },
        )
        .unwrap();
    assert!(!rejected.succeeded);
    assert_eq!(rejected.error_code, "TRANSPORT_REJECTED");

    assert!(
        runtime
            .gossip_vote(
                generation,
                vec![1],
                Vec::new(),
                false,
                &FakeTransport {
                    succeed: true,
                    stale: true,
                },
            )
            .is_err()
    );
}

#[test]
fn scheduled_gossip_rejection_retries_without_committing_counters() {
    use crate::maybe_broadcast_votes::{
        MaybeBroadcastVotesActionId, VoteBroadcastFamily, VoteBroadcastRequestId,
    };

    let runtime = ConsensusApplicationRuntime::new(vec![identity()], 1).unwrap();
    let generation = runtime.begin_run().unwrap();
    let expected = VoteBroadcastCounters {
        broadcast_votes: 1,
        rebroadcast_votes: 0,
        broadcast_reward_votes: 0,
        rebroadcast_reward_votes: 0,
    };
    let directory = tempfile::tempdir().unwrap();
    let storage =
        rustaxa_storage::Storage::new(rustaxa_storage::Config::new(directory.path().into()))
            .unwrap();
    let pbft = PbftService::restore(
        std::sync::Arc::new(storage),
        crate::pbft::service::test_config(0),
    )
    .unwrap();
    pbft.enable_validator_vote_metrics();
    let batch = MaybeBroadcastVotesBatch {
        requests: vec![ConsensusVoteTransportRequest::Vote {
            request_id: VoteBroadcastRequestId {
                action_id: MaybeBroadcastVotesActionId(9),
                ordinal: 1,
            },
            family: VoteBroadcastFamily::OwnVote,
            canonical_vote_rlp: vec![0xc0],
            proposed_block_rlp: None,
            rebroadcast: false,
        }],
        next_counters: expected,
    };
    let transport = FailOnceTransport {
        calls: std::sync::atomic::AtomicUsize::new(0),
    };

    assert_eq!(
        runtime
            .dispatch_scheduled_gossip(generation, &batch, &transport, &pbft, None)
            .unwrap(),
        None
    );
    assert_eq!(
        runtime
            .dispatch_scheduled_gossip(generation, &batch, &transport, &pbft, None)
            .unwrap()
            .unwrap()
            .counters,
        expected
    );
    assert_eq!(transport.calls.load(Ordering::Acquire), 2);
    assert_eq!(
        pbft.validator_vote_outcomes().handoff,
        [[0, 0], [0, 0], [1, 1]]
    );
    assert_eq!(
        pbft.validator_vote_counts(),
        crate::ValidatorVoteCounts::default()
    );
}
