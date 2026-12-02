//! Checks drain ordering, per-lane isolation, budgets and acknowledgements.

use super::*;

#[test]
fn drain_work_preserves_effect_order_and_budget() {
    let mut api = ConsensusNetworkApi::new();
    let first = NetworkEffect {
        effect_id: 0,
        source_payload_id: 0,
        transport_lane: 6,
        kind: NETWORK_EFFECT_KIND_REQUEST_SYNC,
        peer_id: peer(1),
        packet_kind: 0,
        payload_bytes: Vec::new(),
        object_kind: 0,
        object_hash: [0; 32],
        sync_kind: 2,
        sync_start: 10,
        reason_code: 0,
        dependency_id: 0,
        period: 0,
        round: 0,
    };
    let second = NetworkEffect {
        effect_id: 0,
        source_payload_id: 0,
        transport_lane: 6,
        kind: NETWORK_EFFECT_KIND_DRIVE_CONSENSUS_PROGRESS,
        peer_id: [0; 64],
        packet_kind: 0,
        payload_bytes: Vec::new(),
        object_kind: 0,
        object_hash: [0; 32],
        sync_kind: 0,
        sync_start: 0,
        reason_code: 0,
        dependency_id: 0,
        period: 11,
        round: 3,
    };
    api.enqueue_effect(first);
    api.enqueue_effect(second);

    let first_batch = api.drain_work(6, 1);
    assert_eq!(first_batch.status, NETWORK_EFFECT_BATCH_STATUS_OK);
    assert_eq!(first_batch.effects.len(), 1);
    assert!(first_batch.more_available);
    assert_eq!(first_batch.effects[0].effect_id, 1);
    assert_eq!(
        first_batch.effects[0].kind,
        NETWORK_EFFECT_KIND_REQUEST_SYNC
    );

    let second_batch = api.drain_work(6, 10);
    assert_eq!(second_batch.effects.len(), 1);
    assert!(!second_batch.more_available);
    assert_eq!(second_batch.effects[0].effect_id, 2);
    assert_eq!(
        second_batch.effects[0].kind,
        NETWORK_EFFECT_KIND_DRIVE_CONSENSUS_PROGRESS
    );
}

#[test]
fn drain_work_applies_fixed_native_maximum() {
    let mut api = ConsensusNetworkApi::new();
    let effect = NetworkEffect {
        effect_id: 0,
        source_payload_id: 0,
        transport_lane: 6,
        kind: NETWORK_EFFECT_KIND_REQUEST_SYNC,
        peer_id: peer(1),
        packet_kind: 0,
        payload_bytes: Vec::new(),
        object_kind: 0,
        object_hash: [0; 32],
        sync_kind: NETWORK_SYNC_KIND_PBFT_CHAIN,
        sync_start: 1,
        reason_code: 0,
        dependency_id: 0,
        period: 0,
        round: 0,
    };
    for _ in 0..=MAX_EFFECTS_PER_DRAIN {
        api.enqueue_effect(effect.clone());
    }

    let batch = api.drain_work(6, u32::MAX);
    assert_eq!(batch.effects.len(), MAX_EFFECTS_PER_DRAIN);
    assert!(batch.more_available);
    assert_eq!(api.drain_work(6, u32::MAX).effects.len(), 1);
}

#[test]
fn report_effect_results_counts_failures() {
    let mut api = ConsensusNetworkApi::new();

    let ack = api.report_effect_results(vec![
        NetworkEffectResult {
            effect_id: 1,
            kind: 0,
            peer_id: [0; 64],
            packet_kind: 0,
            object_kind: 0,
            object_hash: [0; 32],
            status: NETWORK_EFFECT_RESULT_STATUS_OK,
            diagnostic: String::new(),
            admission_accepted: false,
            admission_already_present: false,
            admission_mark_vote_known: false,
            admission_gossip_vote: false,
            admission_report_slashing: false,
        },
        NetworkEffectResult {
            effect_id: 2,
            kind: 0,
            peer_id: [0; 64],
            packet_kind: 0,
            object_kind: 0,
            object_hash: [0; 32],
            status: NETWORK_EFFECT_RESULT_STATUS_FAILED,
            diagnostic: "send failed".to_owned(),
            admission_accepted: false,
            admission_already_present: false,
            admission_mark_vote_known: false,
            admission_gossip_vote: false,
            admission_report_slashing: false,
        },
    ]);

    assert_eq!(ack.status, NETWORK_EFFECT_ACK_STATUS_UNKNOWN_EFFECT_ID);
    assert_eq!(ack.accepted_results, 0);
    assert_eq!(ack.failed_results, 1);
    assert_eq!(ack.error_code, ERROR_UNKNOWN_EFFECT_ID);
}

#[test]
fn report_effect_results_accepts_known_drained_effects() {
    let mut api = ConsensusNetworkApi::new();
    api.enqueue_effect(NetworkEffect {
        effect_id: 0,
        source_payload_id: 1,
        transport_lane: 6,
        kind: NETWORK_EFFECT_KIND_SEND_PACKET,
        peer_id: peer(1),
        packet_kind: 1,
        payload_bytes: vec![1],
        object_kind: 0,
        object_hash: [0; 32],
        sync_kind: 0,
        sync_start: 0,
        reason_code: 0,
        dependency_id: 0,
        period: 0,
        round: 0,
    });
    let batch = api.drain_work(6, 1);
    assert_eq!(batch.effects[0].effect_id, 1);

    let ack = api.report_effect_results(vec![effect_result(
        &batch.effects[0],
        NETWORK_EFFECT_RESULT_STATUS_OK,
    )]);

    assert_eq!(ack.status, NETWORK_EFFECT_ACK_STATUS_ACCEPTED);
    assert_eq!(ack.accepted_results, 1);
    assert_eq!(ack.failed_results, 0);
    assert_eq!(ack.error_code, "");
    assert!(api.outstanding_effects.is_empty());
}

#[test]
fn report_effect_results_rejects_mismatched_effect_identity() {
    let mut api = ConsensusNetworkApi::new();
    api.enqueue_effect(NetworkEffect {
        effect_id: 0,
        source_payload_id: 1,
        transport_lane: 6,
        kind: NETWORK_EFFECT_KIND_MARK_PEER_KNOWN,
        peer_id: peer(1),
        packet_kind: 0,
        payload_bytes: Vec::new(),
        object_kind: NETWORK_OBJECT_KIND_PBFT_VOTE,
        object_hash: hash(0xAA),
        sync_kind: 0,
        sync_start: 0,
        reason_code: 0,
        dependency_id: 0,
        period: 0,
        round: 0,
    });
    let batch = api.drain_work(6, 1);
    let mut result = effect_result(&batch.effects[0], NETWORK_EFFECT_RESULT_STATUS_OK);
    result.object_hash = hash(0xBB);

    let ack = api.report_effect_results(vec![result]);

    assert_eq!(
        ack.status,
        NETWORK_EFFECT_ACK_STATUS_MISMATCHED_EFFECT_RESULT
    );
    assert_eq!(ack.accepted_results, 0);
    assert_eq!(ack.failed_results, 0);
    assert_eq!(ack.error_code, ERROR_MISMATCHED_EFFECT_RESULT);
    assert_eq!(api.outstanding_effects.len(), 1);
}

#[test]
fn gossip_payloads_survive_producer_scope_and_drain_fifo() {
    let mut api = ConsensusNetworkApi::new();
    for byte in [1, 2] {
        let mut context = vote_context();
        context.transport_lane = 6;
        context.enqueue_admission = true;
        context.peer_id = peer(byte);
        context.vote_hash = hash(byte);
        context.vote_rlp = vec![0xc1, byte];
        context.pbft_block_rlp = Vec::new();
        context.pbft_block_hash = [0; 32];
        context.pbft_block_period = 0;
        context.source_payload_id = u64::from(byte);
        api.ingest_pbft_vote(vote_fact(10, 3, 2, PbftVoteType::Soft), context);
    }

    let batch = api.drain_work(6, 2);
    assert_eq!(batch.effects.len(), 2);
    assert_eq!(batch.effects[0].payload_bytes, vec![0xc1, 1]);
    assert_eq!(batch.effects[1].payload_bytes, vec![0xc1, 2]);
    let mut result_one = effect_result(&batch.effects[0], NETWORK_EFFECT_RESULT_STATUS_OK);
    result_one.admission_accepted = true;
    let mut result_two = effect_result(&batch.effects[1], NETWORK_EFFECT_RESULT_STATUS_OK);
    result_two.admission_accepted = true;
    api.report_effect_results(vec![result_one, result_two]);
}

#[test]
fn drain_work_isolates_interleaved_transport_lanes() {
    let mut api = ConsensusNetworkApi::new();
    for (transport_lane, byte) in [(6, 1), (5, 2), (6, 3), (5, 4)] {
        let mut context = vote_context();
        context.transport_lane = transport_lane;
        context.enqueue_admission = true;
        context.peer_id = peer(byte);
        context.vote_hash = hash(byte);
        context.vote_rlp = vec![0xc1, byte];
        context.pbft_block_rlp = Vec::new();
        context.pbft_block_hash = [0; 32];
        context.pbft_block_period = 0;
        context.source_payload_id = u64::from(byte);
        api.ingest_pbft_vote(vote_fact(10, 3, 2, PbftVoteType::Soft), context);
    }

    let first_v5 = api.drain_work(5, 1);
    assert_eq!(first_v5.effects.len(), 1);
    assert_eq!(first_v5.effects[0].effect_id, 2);
    assert_eq!(first_v5.effects[0].payload_bytes, vec![0xc1, 2]);
    assert!(first_v5.more_available);

    let latest = api.drain_work(6, 10);
    assert_eq!(latest.effects.len(), 2);
    assert_eq!(latest.effects[0].effect_id, 1);
    assert_eq!(latest.effects[0].payload_bytes, vec![0xc1, 1]);
    assert_eq!(latest.effects[1].effect_id, 3);
    assert_eq!(latest.effects[1].payload_bytes, vec![0xc1, 3]);
    assert!(!latest.more_available);

    let second_v5 = api.drain_work(5, 10);
    assert_eq!(second_v5.effects.len(), 1);
    assert_eq!(second_v5.effects[0].effect_id, 4);
    assert_eq!(second_v5.effects[0].payload_bytes, vec![0xc1, 4]);
    assert!(!second_v5.more_available);
}

#[test]
fn source_scoped_drain_retains_unrelated_same_lane_work() {
    let mut api = ConsensusNetworkApi::new();
    for (source_payload_id, byte) in [(41, 1), (42, 2), (41, 3)] {
        let mut context = vote_context();
        context.transport_lane = 6;
        context.enqueue_admission = true;
        context.peer_id = peer(byte);
        context.vote_hash = hash(byte);
        context.vote_rlp = vec![0xc1, byte];
        context.source_payload_id = source_payload_id;
        api.ingest_pbft_vote(vote_fact(10, 3, 2, PbftVoteType::Soft), context);
    }

    let scoped = api.drain_work_matching(6, Some(41), 10, false);
    assert_eq!(scoped.effects.len(), 2);
    assert_eq!(scoped.effects[0].source_payload_id, 41);
    assert_eq!(scoped.effects[1].source_payload_id, 41);
    assert!(!scoped.more_available);

    let retained = api.drain_work(6, 10);
    assert_eq!(retained.effects.len(), 1);
    assert_eq!(retained.effects[0].source_payload_id, 42);
}

#[test]
fn proposal_egress_cannot_cross_generic_drain() {
    let mut api = ConsensusNetworkApi::new();
    for (lane, source, byte) in [(6, 41, 1), (6, 41, 2), (6, 42, 3), (5, 41, 4)] {
        let mut context = vote_context();
        context.transport_lane = lane;
        context.enqueue_admission = true;
        context.peer_id = peer(byte);
        context.vote_hash = hash(byte);
        context.vote_rlp = vec![0xc1, byte];
        context.source_payload_id = source;
        api.ingest_pbft_vote(vote_fact(10, 3, 2, PbftVoteType::Soft), context);
    }
    api.proposal_egress_effects.extend([1, 3, 4]);

    let generic = api.drain_work_matching(6, Some(41), 10, false);
    assert_eq!(generic.effects.len(), 1);
    assert_eq!(generic.effects[0].effect_id, 2);
    assert!(!generic.more_available);
    assert!(api.drain_work(6, 10).effects.is_empty());

    let owned = api.drain_work_matching(6, Some(41), 10, true);
    assert_eq!(owned.effects.len(), 1);
    assert_eq!(owned.effects[0].effect_id, 1);
    assert!(!owned.more_available);
    assert_eq!(api.proposal_egress_effects, HashSet::from([3, 4]));

    api.cancel_pending_effects(&[3]);
    assert!(
        api.drain_work_matching(6, Some(42), 10, true)
            .effects
            .is_empty()
    );
    assert_eq!(api.proposal_egress_effects, HashSet::from([4]));
}
