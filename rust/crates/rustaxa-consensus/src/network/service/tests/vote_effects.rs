//! Checks attached block publication, dependent marks and executor validation.

use super::*;

#[test]
fn post_admission_route_emits_source_known_follow_up_after_native_block_publication() {
    let mut api = ConsensusNetworkApi::new();
    let mut context = vote_context();
    context.transport_lane = 6;
    context.peer_id = peer(10);
    context.source_payload_id = 79;
    context.enqueue_admission = true;
    context.vote_hash = hash(0xEF);
    context.vote_rlp = vec![0xc3, 1, 2, 3];
    context.pbft_block_rlp = vec![0xc2, 4, 5];
    context.pbft_block_hash = hash(0xAB);
    context.pbft_block_period = 42;

    let decision = api.ingest_pbft_vote(vote_fact(10, 3, 2, PbftVoteType::Soft), context);

    assert!(decision.routed);
    assert_eq!(decision.status, NETWORK_INGRESS_STATUS_ACCEPTED);
    assert_eq!(decision.queued_effect_count, 1);

    let publication = api.drain_work(6, 10);
    assert_eq!(publication.effects.len(), 1);
    assert_eq!(
        publication.effects[0].kind,
        NETWORK_EFFECT_KIND_RECORD_CONSENSUS_OBJECT
    );
    assert_eq!(
        publication.effects[0].object_kind,
        NETWORK_OBJECT_KIND_PBFT_VOTE
    );
    assert_eq!(publication.effects[0].object_hash, hash(0xEF));
    assert_eq!(publication.effects[0].payload_bytes, vec![0xc3, 1, 2, 3]);
    assert_eq!(
        decision.application_effect_id,
        publication.effects[0].effect_id
    );
    let mut result = effect_result(&publication.effects[0], NETWORK_EFFECT_RESULT_STATUS_OK);
    result.admission_accepted = true;
    result.admission_gossip_vote = true;
    api.report_effect_results(vec![result]);

    let dependents = api.drain_work(6, 10);
    assert_eq!(dependents.effects.len(), 1);
    assert_eq!(
        dependents.effects[0].kind,
        NETWORK_EFFECT_KIND_MARK_PEER_KNOWN
    );
    assert_eq!(
        dependents.effects[0].object_kind,
        NETWORK_OBJECT_KIND_PBFT_BLOCK
    );
    assert_eq!(dependents.effects[0].dependency_id, 0);
}

#[test]
fn exact_duplicate_still_routes_attached_proposed_block_without_gossip() {
    let mut api = ConsensusNetworkApi::new();
    let mut context = vote_context();
    context.transport_lane = 6;
    context.peer_id = peer(9);
    context.vote_hash = hash(0xAA);
    context.vote_rlp = vec![0xc1, 1];
    context.pbft_block_rlp = vec![0xc1, 2];
    context.pbft_block_hash = hash(0xBB);
    context.pbft_block_period = 11;
    context.enqueue_admission = true;
    let decision = api.ingest_pbft_vote(vote_fact(10, 3, 2, PbftVoteType::Soft), context);

    assert_eq!(decision.queued_effect_count, 1);
    let first = api.drain_work(6, 10);
    assert_eq!(
        first.effects[0].kind,
        NETWORK_EFFECT_KIND_RECORD_CONSENSUS_OBJECT
    );
    let mut result = effect_result(&first.effects[0], NETWORK_EFFECT_RESULT_STATUS_OK);
    result.admission_already_present = true;
    api.report_effect_results(vec![result]);
    let dependent = api.drain_work(6, 10);
    assert_eq!(dependent.effects.len(), 2);
    assert_eq!(
        dependent.effects[0].kind,
        NETWORK_EFFECT_KIND_MARK_PEER_KNOWN
    );
    assert_eq!(
        dependent.effects[0].object_kind,
        NETWORK_OBJECT_KIND_PBFT_BLOCK
    );
}

#[test]
fn failed_admission_cancels_dependent_known_and_gossip_effects() {
    let mut api = ConsensusNetworkApi::new();
    let mut context = vote_context();
    context.transport_lane = 6;
    context.peer_id = peer(9);
    context.vote_hash = hash(0xAA);
    context.vote_rlp = vec![0xc1, 1];
    context.pbft_block_rlp = vec![0xc1, 2];
    context.pbft_block_hash = hash(0xBB);
    context.pbft_block_period = 11;
    context.enqueue_admission = true;
    api.ingest_pbft_vote(vote_fact(10, 3, 2, PbftVoteType::Soft), context);

    let publication = api.drain_work(6, 10);
    assert_eq!(publication.effects.len(), 1);
    let result = effect_result(&publication.effects[0], NETWORK_EFFECT_RESULT_STATUS_FAILED);
    let ack = api.report_effect_results(vec![result]);
    assert_eq!(ack.status, NETWORK_EFFECT_ACK_STATUS_ACCEPTED);

    let cancelled = api.drain_work(6, 10);
    assert!(cancelled.effects.is_empty());
    assert!(!cancelled.more_available);
}

#[test]
fn failed_block_known_ack_leaves_no_generic_gossip_after_native_publication() {
    let mut api = ConsensusNetworkApi::new();
    let mut context = vote_context();
    context.enqueue_admission = true;
    context.vote_hash = hash(0xA2);
    context.vote_rlp = vec![0xc1, 1];
    context.pbft_block_rlp = vec![0xc1, 2];
    context.pbft_block_hash = hash(0xB2);
    context.pbft_block_period = 11;
    api.ingest_pbft_vote(vote_fact(10, 3, 2, PbftVoteType::Soft), context);

    let admission = api.drain_work(6, 1);
    let mut admission_result =
        effect_result(&admission.effects[0], NETWORK_EFFECT_RESULT_STATUS_OK);
    admission_result.admission_accepted = true;
    admission_result.admission_gossip_vote = true;
    api.report_effect_results(vec![admission_result]);

    let block_known = api.drain_work(6, 1);
    assert_eq!(
        block_known.effects[0].object_kind,
        NETWORK_OBJECT_KIND_PBFT_BLOCK
    );
    api.report_effect_results(vec![effect_result(
        &block_known.effects[0],
        NETWORK_EFFECT_RESULT_STATUS_FAILED,
    )]);

    assert!(api.drain_work(6, 10).effects.is_empty());
}

#[test]
fn admission_result_validation_rejects_impossible_or_unscoped_outcomes() {
    let mut api = ConsensusNetworkApi::new();
    let mut context = vote_context();
    context.enqueue_admission = true;
    context.vote_hash = hash(0xA1);
    context.vote_rlp = vec![0xc1, 1];
    let decision = api.ingest_pbft_vote(vote_fact(10, 3, 2, PbftVoteType::Soft), context);
    let batch = api.drain_work(6, 1);
    assert_eq!(decision.application_effect_id, batch.effects[0].effect_id);

    let mut impossible = effect_result(&batch.effects[0], NETWORK_EFFECT_RESULT_STATUS_OK);
    impossible.admission_accepted = true;
    impossible.admission_already_present = true;
    let ack = api.report_effect_results(vec![impossible]);
    assert_eq!(
        ack.status,
        NETWORK_EFFECT_ACK_STATUS_MISMATCHED_EFFECT_RESULT
    );

    let mut retry = effect_result(&batch.effects[0], NETWORK_EFFECT_RESULT_STATUS_OK);
    retry.admission_accepted = true;
    retry.admission_mark_vote_known = true;
    assert_eq!(
        api.report_effect_results(vec![retry]).status,
        NETWORK_EFFECT_ACK_STATUS_ACCEPTED
    );

    let follow_up = api.drain_work(6, 1);
    assert_eq!(
        follow_up.effects[0].kind,
        NETWORK_EFFECT_KIND_MARK_PEER_KNOWN
    );
    let mut unscoped = effect_result(&follow_up.effects[0], NETWORK_EFFECT_RESULT_STATUS_OK);
    unscoped.admission_accepted = true;
    assert_eq!(
        api.report_effect_results(vec![unscoped]).status,
        NETWORK_EFFECT_ACK_STATUS_MISMATCHED_EFFECT_RESULT
    );
}
