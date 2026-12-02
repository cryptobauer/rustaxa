//! Checks native vote and bundle preflight, routing and cancellation.

use super::*;

#[test]
fn ingest_pbft_vote_queues_pbft_chain_sync_effect() {
    let mut api = ConsensusNetworkApi::new();

    let decision = api.ingest_pbft_vote(vote_fact(14, 3, 1, PbftVoteType::Soft), vote_context());

    assert!(decision.routed);
    assert!(decision.payload_accepted);
    assert_eq!(decision.payload_id, 99);
    assert_eq!(
        decision.status,
        PbftVoteIngressStatus::InvalidPeriodTooBig.as_u8()
    );
    assert_eq!(
        decision.error_code,
        "PBFT_VOTE_INGRESS_INVALID_PERIOD_TOO_BIG"
    );
    assert_eq!(decision.queued_effect_count, 1);

    let batch = api.drain_work(6, 10);
    assert_eq!(batch.effects.len(), 1);
    let effect = &batch.effects[0];
    assert_eq!(effect.kind, NETWORK_EFFECT_KIND_REQUEST_SYNC);
    assert_eq!(effect.peer_id, peer(7));
    assert_eq!(effect.sync_kind, NETWORK_SYNC_KIND_PBFT_CHAIN);
    assert_eq!(effect.sync_start, 10);
    assert_eq!(effect.payload_bytes, vec![0xc1, 0x0a]);
    assert_eq!(effect.source_payload_id, 99);

    let started = api.begin_pbft_sync(NetworkPbftSyncStartRequest {
        start: true,
        now_ms: 1_000,
        local_pbft_synced_period: effect.sync_start - 1,
        local_pbft_chain_size: effect.sync_start - 1,
        candidates: vec![sync_candidate(7, 20, 20)],
    });
    assert!(started.started);
    assert_eq!(started.peer_id, effect.peer_id);
    assert_eq!(started.request_period, effect.sync_start);
    assert_eq!(
        encode_get_pbft_sync_packet(started.request_period),
        effect.payload_bytes
    );
    let stopped = api.stop_pbft_sync(NetworkPbftSyncStopRequest {
        generation: started.generation,
        peer_id: started.peer_id,
        reason: NETWORK_PBFT_SYNC_STOP_REASON_TRANSPORT_FAILED,
    });
    assert!(stopped.stopped);
    assert!(!api.pbft_sync_status(1_001).active);
    assert_eq!(
        api.pbft_sync_status(1_001).last_stop_reason,
        NETWORK_PBFT_SYNC_STOP_REASON_TRANSPORT_FAILED
    );
}

#[test]
fn ingest_pbft_vote_bundle_queues_report_and_disconnect_for_propose_votes() {
    let mut api = ConsensusNetworkApi::new();

    let decisions = api.ingest_pbft_vote_bundle(
        vote_fact(10, 3, 2, PbftVoteType::Propose),
        vec![vote_fact(10, 3, 2, PbftVoteType::Propose)],
        vec![vote_context()],
    );
    let decision = &decisions[0];

    assert_eq!(
        decision.status,
        PbftVoteIngressStatus::UnsupportedBundleProposeVote.as_u8()
    );
    assert_eq!(decision.queued_effect_count, 2);

    let batch = api.drain_work(6, 10);
    assert_eq!(batch.effects.len(), 2);
    assert_eq!(batch.effects[0].kind, NETWORK_EFFECT_KIND_REPORT_PEER);
    assert_eq!(
        batch.effects[0].reason_code,
        NETWORK_REASON_UNSUPPORTED_BUNDLE_PROPOSE_VOTE
    );
    assert_eq!(batch.effects[1].kind, NETWORK_EFFECT_KIND_DISCONNECT_PEER);
    assert_eq!(
        batch.effects[1].reason_code,
        NETWORK_REASON_UNSUPPORTED_BUNDLE_PROPOSE_VOTE
    );
}

#[test]
fn bundle_admission_releases_private_aggregation_without_generic_gossip() {
    let mut api = ConsensusNetworkApi::new();
    let reference = vote_fact(10, 3, 2, PbftVoteType::Soft);
    let votes = [
        canonical_bundle_vote(0x42),
        canonical_bundle_vote(0x43),
        canonical_bundle_vote(0x44),
    ];
    let decisions = api.ingest_pbft_vote_bundle(
        reference,
        vec![reference; votes.len()],
        votes.iter().map(bundle_context).collect(),
    );

    for (index, decision) in decisions.iter().enumerate() {
        assert_eq!(decision.status, NETWORK_INGRESS_STATUS_ACCEPTED);
        let admission = api.drain_work(6, 1);
        let effect = admission
            .effects
            .iter()
            .find(|effect| effect.effect_id == decision.application_effect_id)
            .unwrap();
        let mut result = effect_result(effect, NETWORK_EFFECT_RESULT_STATUS_OK);
        result.admission_accepted = index != 1;
        api.report_effect_results(vec![result]);
    }

    assert!(api.drain_work(6, 10).effects.is_empty());
}

#[test]
fn bundle_admission_does_not_gossip_when_every_member_is_rejected() {
    let mut api = ConsensusNetworkApi::new();
    let reference = vote_fact(10, 3, 2, PbftVoteType::Soft);
    let vote = canonical_bundle_vote(0x42);

    api.ingest_pbft_vote_bundle(reference, vec![reference], vec![bundle_context(&vote)]);
    let admission = api.drain_work(6, 10);
    api.report_effect_results(vec![effect_result(
        &admission.effects[0],
        NETWORK_EFFECT_RESULT_STATUS_OK,
    )]);

    assert!(api.drain_work(6, 10).effects.is_empty());
}

#[test]
fn bundle_preflight_rejects_late_mismatch_before_any_admission() {
    let mut api = ConsensusNetworkApi::new();
    let reference = vote_fact(10, 3, 2, PbftVoteType::Soft);
    let votes = [canonical_bundle_vote(0x42), canonical_bundle_vote(0x43)];
    let decisions = api.ingest_pbft_vote_bundle(
        reference,
        vec![reference, vote_fact(10, 4, 2, PbftVoteType::Soft)],
        votes.iter().map(bundle_context).collect(),
    );

    assert_eq!(decisions.len(), 1);
    assert_eq!(
        decisions[0].status,
        PbftVoteIngressStatus::BundleVoteMismatch.as_u8()
    );
    let effects = api.drain_work(6, 10).effects;
    assert!(effects.iter().all(|effect| {
        effect.kind != NETWORK_EFFECT_KIND_RECORD_CONSENSUS_OBJECT
            || effect.object_kind != NETWORK_OBJECT_KIND_PBFT_VOTE
    }));
}

#[test]
fn bundle_slashing_result_cancels_remaining_admissions_and_gossip() {
    let mut api = ConsensusNetworkApi::new();
    let reference = vote_fact(10, 3, 2, PbftVoteType::Soft);
    let votes = [
        canonical_bundle_vote(0x42),
        canonical_bundle_vote(0x43),
        canonical_bundle_vote(0x44),
    ];
    let decisions = api.ingest_pbft_vote_bundle(
        reference,
        vec![reference; votes.len()],
        votes.iter().map(bundle_context).collect(),
    );

    let first = api.drain_work(6, 1);
    let mut first_result = effect_result(&first.effects[0], NETWORK_EFFECT_RESULT_STATUS_OK);
    first_result.admission_accepted = true;
    api.report_effect_results(vec![first_result]);

    let second = api.drain_work(6, 1);
    assert_eq!(
        second.effects[0].effect_id,
        decisions[1].application_effect_id
    );
    let mut slashing = effect_result(&second.effects[0], NETWORK_EFFECT_RESULT_STATUS_OK);
    slashing.admission_report_slashing = true;
    api.report_effect_results(vec![slashing]);

    assert_ne!(decisions[2].application_effect_id, 0);
    assert!(api.drain_work(6, 10).effects.is_empty());
}

#[test]
fn composed_bundle_infrastructure_error_cancels_every_unadmitted_effect() {
    let api = Arc::new(Mutex::new(ConsensusNetworkApi::new()));
    let reference = vote_fact(10, 3, 2, PbftVoteType::Soft);
    let votes = [
        canonical_bundle_vote(0x45),
        canonical_bundle_vote(0x46),
        canonical_bundle_vote(0x47),
    ];
    let error = ConsensusNetworkService::ingest_and_admit_pbft_vote_bundle_with(
        &api,
        reference,
        vec![reference; votes.len()],
        votes.iter().map(bundle_context).collect(),
        |_| Err(anyhow!("INJECTED_ADMISSION_FAILURE")),
    )
    .expect_err("injected application-root admission error");
    assert_eq!(error.to_string(), "INJECTED_ADMISSION_FAILURE");

    let mut api = api.lock().unwrap();
    assert!(api.pending_vote_admissions.is_empty());
    assert!(api.pending_vote_bundles.is_empty());
    assert!(api.drain_work(6, 10).effects.is_empty());
}

#[test]
fn bundle_failure_cleanup_cancels_accepted_prefix_followups() {
    let mut api = ConsensusNetworkApi::new();
    let reference = vote_fact(10, 3, 2, PbftVoteType::Soft);
    let votes = [canonical_bundle_vote(0x48), canonical_bundle_vote(0x49)];
    let decisions = api.ingest_pbft_vote_bundle(
        reference,
        vec![reference; votes.len()],
        votes.iter().map(bundle_context).collect(),
    );
    let first = api
        .take_native_vote_admission(decisions[0].application_effect_id)
        .expect("first bundle admission");
    let bundle_id = first.bundle.as_ref().expect("bundle member").bundle_id;
    let result = NetworkEffectResult {
        effect_id: 0,
        kind: NETWORK_EFFECT_KIND_RECORD_CONSENSUS_OBJECT,
        peer_id: first.peer_id,
        packet_kind: 0,
        object_kind: NETWORK_OBJECT_KIND_PBFT_VOTE,
        object_hash: first.vote_hash,
        status: NETWORK_EFFECT_RESULT_STATUS_OK,
        diagnostic: String::new(),
        admission_accepted: true,
        admission_already_present: false,
        admission_mark_vote_known: true,
        admission_gossip_vote: true,
        admission_report_slashing: false,
    };
    let follow_up_effect_ids = api.enqueue_vote_admission_follow_ups(first, &result);
    assert!(!follow_up_effect_ids.is_empty());

    api.cancel_vote_bundle(bundle_id);
    api.cancel_pending_effects(&follow_up_effect_ids);
    assert!(api.pending_vote_admissions.is_empty());
    assert!(api.pending_vote_bundles.is_empty());
    assert!(api.drain_work(6, 10).effects.is_empty());
}

#[test]
fn final_bundle_slashing_result_never_releases_accepted_prefix() {
    let mut api = ConsensusNetworkApi::new();
    let reference = vote_fact(10, 3, 2, PbftVoteType::Soft);
    let votes = [canonical_bundle_vote(0x42), canonical_bundle_vote(0x43)];
    api.ingest_pbft_vote_bundle(
        reference,
        vec![reference; votes.len()],
        votes.iter().map(bundle_context).collect(),
    );

    let first = api.drain_work(6, 1);
    let mut first_result = effect_result(&first.effects[0], NETWORK_EFFECT_RESULT_STATUS_OK);
    first_result.admission_accepted = true;
    api.report_effect_results(vec![first_result]);

    let second = api.drain_work(6, 1);
    let mut slashing = effect_result(&second.effects[0], NETWORK_EFFECT_RESULT_STATUS_OK);
    slashing.admission_accepted = true;
    slashing.admission_report_slashing = true;
    api.report_effect_results(vec![slashing]);

    assert!(api.drain_work(6, 10).effects.is_empty());
}

#[test]
fn bundle_executor_failure_cleans_session_and_allows_next_bundle() {
    let mut api = ConsensusNetworkApi::new();
    let reference = vote_fact(10, 3, 2, PbftVoteType::Soft);
    let first_vote = canonical_bundle_vote(0x42);
    api.ingest_pbft_vote_bundle(
        reference,
        vec![reference],
        vec![bundle_context(&first_vote)],
    );
    let failed = api.drain_work(6, 1);
    api.report_effect_results(vec![effect_result(
        &failed.effects[0],
        NETWORK_EFFECT_RESULT_STATUS_FAILED,
    )]);
    assert!(api.drain_work(6, 10).effects.is_empty());

    let next_vote = canonical_bundle_vote(0x43);
    api.ingest_pbft_vote_bundle(reference, vec![reference], vec![bundle_context(&next_vote)]);
    let next = api.drain_work(6, 1);
    let mut accepted = effect_result(&next.effects[0], NETWORK_EFFECT_RESULT_STATUS_OK);
    accepted.admission_accepted = true;
    api.report_effect_results(vec![accepted]);
    assert!(api.drain_work(6, 10).effects.is_empty());
}
