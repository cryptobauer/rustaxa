//! Checks previous-round query, payload validation and result dependencies.

use super::*;

#[test]
fn local_failure_decisions_are_typed_and_never_claim_effects() {
    for (status, error_code) in [
        (
            NETWORK_INGRESS_STATUS_LOCAL_LOOKUP_FAILED,
            ERROR_NEXT_VOTES_LOOKUP_FAILED,
        ),
        (
            NETWORK_INGRESS_STATUS_INVALID_NATIVE_RESULT,
            ERROR_PILLAR_VOTES_INVALID_NATIVE_RESULT,
        ),
        (
            NETWORK_INGRESS_STATUS_PILLAR_VOTES_NO_DATA,
            ERROR_PILLAR_VOTES_NO_DATA,
        ),
    ] {
        let decision = local_network_decision(77, status, error_code);
        assert_eq!(decision.status, status);
        assert_eq!(decision.error_code, error_code);
        assert_eq!(decision.queued_effect_count, 0);
        assert_eq!(decision.application_effect_id, 0);
    }
}

#[test]
fn next_votes_request_gate_accepts_only_eligible_previous_round_query() {
    for (request, current_period, current_round, expected_status) in [
        (
            NetworkPbftNextVotesBundleRequest {
                peer_period: 9,
                ..next_votes_request()
            },
            10,
            3,
            NETWORK_INGRESS_STATUS_NEXT_VOTES_PERIOD_MISMATCH,
        ),
        (
            next_votes_request(),
            10,
            1,
            NETWORK_INGRESS_STATUS_NEXT_VOTES_NO_PREVIOUS_ROUND,
        ),
        (
            NetworkPbftNextVotesBundleRequest {
                peer_round: 4,
                ..next_votes_request()
            },
            10,
            3,
            NETWORK_INGRESS_STATUS_NEXT_VOTES_PEER_ROUND_AHEAD,
        ),
    ] {
        let decision =
            next_votes_request_rejection(&request, current_period, current_round).unwrap();
        assert!(decision.routed);
        assert_eq!(decision.status, expected_status);
        assert_eq!(decision.queued_effect_count, 0);
        assert_eq!(decision.application_effect_id, 0);
    }
    assert!(next_votes_request_rejection(&next_votes_request(), 10, 3).is_none());
}

#[test]
fn get_next_votes_codec_is_canonical_and_exact() {
    let encoded = encode_get_next_votes_packet(10, 2);
    assert_eq!(encoded, vec![0xc2, 0x0a, 0x02]);
    assert_eq!(decode_get_next_votes_packet(&encoded).unwrap(), (10, 2));
    assert!(decode_get_next_votes_packet(&[0xc3, 0x81, 0x0a, 0x02]).is_err());
    assert!(decode_get_next_votes_packet(&[0xc1, 0x0a]).is_err());
}

#[test]
fn failed_next_vote_send_suppresses_its_known_mark() {
    let mut api = ConsensusNetworkApi::new();
    let chunks = validate_next_votes_payloads(
        PbftNextVotesBundleEgressPayloads {
            next_votes_bundle_rlp: optimized_bundle([0x44; 32], 10, 2, 1, 1),
            next_null_votes_bundle_rlp: Vec::new(),
        },
        10,
        2,
    )
    .unwrap();
    api.enqueue_next_votes_bundle_send_effects(next_votes_request(), 10, 3, chunks);
    let send = api.drain_work(6, 10).effects;
    assert_eq!(send.len(), 1);
    api.report_effect_results(vec![effect_result(
        &send[0],
        NETWORK_EFFECT_RESULT_STATUS_FAILED,
    )]);
    assert!(api.drain_work(6, 10).effects.is_empty());
}

#[test]
fn next_votes_native_payloads_chunk_and_order_next_before_next_null_sends() {
    let mut api = ConsensusNetworkApi::new();
    let chunks = validate_next_votes_payloads(
        PbftNextVotesBundleEgressPayloads {
            next_votes_bundle_rlp: optimized_bundle([0x44; 32], 10, 2, 1001, 1),
            next_null_votes_bundle_rlp: optimized_bundle([0; 32], 10, 2, 1, 9),
        },
        10,
        2,
    )
    .unwrap();
    let decision = api.enqueue_next_votes_bundle_send_effects(next_votes_request(), 10, 3, chunks);
    assert_eq!(decision.application_effect_id, 0);
    assert_eq!(decision.queued_effect_count, 1005);

    let sends = api.drain_work(6, 8).effects;
    assert_eq!(sends.len(), 3);
    assert!(sends.iter().all(|effect| {
        effect.kind == NETWORK_EFFECT_KIND_SEND_PACKET
            && effect.packet_kind == NETWORK_PACKET_KIND_PBFT_VOTES_BUNDLE
            && effect.peer_id == peer(7)
            && effect.source_payload_id == 99
    }));
    let first_packet = Rlp::new(&sends[0].payload_bytes);
    let second_packet = Rlp::new(&sends[1].payload_bytes);
    let third_packet = Rlp::new(&sends[2].payload_bytes);
    assert_eq!(first_packet.item_count().unwrap(), 1);
    let first_bundle = first_packet.at(0).unwrap();
    let second_bundle = second_packet.at(0).unwrap();
    let third_bundle = third_packet.at(0).unwrap();
    let first: H256 = first_bundle.val_at(0).unwrap();
    let second: H256 = second_bundle.val_at(0).unwrap();
    let third: H256 = third_bundle.val_at(0).unwrap();
    assert_eq!(first, H256::from([0x44; 32]));
    assert_eq!(second, first);
    assert!(third.is_zero());
    assert_eq!(first_bundle.at(4).unwrap().item_count().unwrap(), 1000);
    assert_eq!(second_bundle.at(4).unwrap().item_count().unwrap(), 1);

    let send_ids = sends
        .iter()
        .map(|send| (send.effect_id, send.peer_id))
        .collect::<HashSet<_>>();
    api.report_effect_results(
        sends
            .iter()
            .map(|send| effect_result(send, NETWORK_EFFECT_RESULT_STATUS_OK))
            .collect(),
    );
    let marks = api.drain_work(6, 2_000).effects;
    assert_eq!(marks.len(), 1002);
    assert!(marks.iter().all(|mark| {
        mark.kind == NETWORK_EFFECT_KIND_MARK_PEER_KNOWN
            && mark.object_kind == NETWORK_OBJECT_KIND_PBFT_VOTE
            && send_ids.contains(&(mark.dependency_id, mark.peer_id))
    }));
}

#[test]
fn next_votes_native_payload_validation_rejects_swapped_family_atomically() {
    let mut api = ConsensusNetworkApi::new();
    assert!(
        validate_next_votes_payloads(
            PbftNextVotesBundleEgressPayloads {
                next_votes_bundle_rlp: optimized_bundle([0; 32], 10, 2, 1, 1),
                next_null_votes_bundle_rlp: optimized_bundle([0x55; 32], 10, 2, 1, 2),
            },
            10,
            2,
        )
        .is_err()
    );
    assert!(api.drain_work(6, 8).effects.is_empty());
}
