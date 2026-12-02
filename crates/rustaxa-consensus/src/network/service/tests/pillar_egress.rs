//! Checks pillar request validation, chunking and exact effect order.

use super::*;

#[test]
fn invalid_pillar_request_reports_before_dependent_disconnect() {
    let mut api = ConsensusNetworkApi::with_pillar_schedule(10, 10);
    let request = pillar_request(9, H256::from_low_u64_be(90));
    let query = decode_get_pillar_votes_bundle_packet(&request.packet_rlp).unwrap();
    let decision = api
        .reject_invalid_pillar_votes_request(&request, &query)
        .unwrap();
    assert_eq!(
        decision.status,
        NETWORK_INGRESS_STATUS_PILLAR_VOTES_INACTIVE
    );
    assert_eq!(decision.queued_effect_count, 2);

    let report = api.drain_work(6, 10);
    assert_eq!(report.effects.len(), 1);
    assert_eq!(report.effects[0].kind, NETWORK_EFFECT_KIND_REPORT_PEER);
    assert!(report.more_available);
    assert_eq!(
        api.report_effect_results(vec![effect_result(
            &report.effects[0],
            NETWORK_EFFECT_RESULT_STATUS_OK,
        )])
        .status,
        NETWORK_EFFECT_ACK_STATUS_ACCEPTED
    );

    let disconnect = api.drain_work(6, 10);
    assert_eq!(disconnect.effects.len(), 1);
    assert_eq!(
        disconnect.effects[0].kind,
        NETWORK_EFFECT_KIND_DISCONNECT_PEER
    );
    assert_eq!(
        disconnect.effects[0].dependency_id,
        report.effects[0].effect_id
    );
}

#[test]
fn pillar_request_requires_exact_pbft_with_pillar_period() {
    let mut api = ConsensusNetworkApi::with_pillar_schedule(10, 10);
    let valid = pillar_request(11, H256::from_low_u64_be(90));
    let valid_query = decode_get_pillar_votes_bundle_packet(&valid.packet_rlp).unwrap();
    assert!(
        api.reject_invalid_pillar_votes_request(&valid, &valid_query)
            .is_none()
    );
    let invalid = pillar_request(12, H256::from_low_u64_be(90));
    let invalid_query = decode_get_pillar_votes_bundle_packet(&invalid.packet_rlp).unwrap();
    let decision = api
        .reject_invalid_pillar_votes_request(&invalid, &invalid_query)
        .unwrap();
    assert_eq!(
        decision.status,
        NETWORK_INGRESS_STATUS_PILLAR_VOTES_INVALID_PERIOD
    );
}

#[test]
fn pillar_native_payloads_send_then_mark_each_vote_known_in_order() {
    let block_hash = H256::from_low_u64_be(91);
    let first = signed_pillar_vote(0x46, 11, 91);
    let second = signed_pillar_vote(0x47, 11, 91);
    let chunks = validate_and_chunk_pillar_votes(
        vec![pillar_record(&first), pillar_record(&second)],
        11,
        block_hash.into(),
    )
    .unwrap();
    assert_eq!(chunks.len(), 1);

    let mut api = ConsensusNetworkApi::with_pillar_schedule(10, 10);
    let request = pillar_request(11, block_hash);
    let query = decode_get_pillar_votes_bundle_packet(&request.packet_rlp).unwrap();
    let decision = api.enqueue_pillar_vote_bundle_send_effects(request, query, chunks);
    assert_eq!(decision.queued_effect_count, 3);
    let send = api.drain_work(6, 10);
    assert_eq!(send.effects.len(), 1);
    assert_eq!(send.effects[0].kind, NETWORK_EFFECT_KIND_SEND_PACKET);
    assert_eq!(
        send.effects[0].packet_kind,
        NETWORK_PACKET_KIND_PILLAR_VOTES_BUNDLE
    );
    assert_eq!(
        rustaxa_types::decode_optimized_pillar_votes_bundle_rlp(
            Rlp::new(&send.effects[0].payload_bytes)
                .at(0)
                .unwrap()
                .as_raw()
        )
        .unwrap(),
        vec![first.clone(), second.clone()]
    );
    api.report_effect_results(vec![effect_result(
        &send.effects[0],
        NETWORK_EFFECT_RESULT_STATUS_OK,
    )]);
    let marks = api.drain_work(6, 10).effects;
    assert_eq!(marks.len(), 2);
    assert_eq!(marks[0].object_hash, <[u8; 32]>::from(first.hash(true)));
    assert_eq!(marks[1].object_hash, <[u8; 32]>::from(second.hash(true)));
    assert!(marks.iter().all(|effect| {
        effect.kind == NETWORK_EFFECT_KIND_MARK_PEER_KNOWN
            && effect.dependency_id == send.effects[0].effect_id
    }));
}

#[test]
fn failed_pillar_bundle_send_suppresses_dependent_known_marks() {
    let block_hash = H256::from_low_u64_be(91);
    let vote = signed_pillar_vote(0x48, 11, 91);
    let chunks =
        validate_and_chunk_pillar_votes(vec![pillar_record(&vote)], 11, block_hash.into()).unwrap();
    let mut api = ConsensusNetworkApi::with_pillar_schedule(10, 10);
    let request = pillar_request(11, block_hash);
    let query = decode_get_pillar_votes_bundle_packet(&request.packet_rlp).unwrap();
    api.enqueue_pillar_vote_bundle_send_effects(request, query, chunks);
    let send = api.drain_work(6, 10).effects;
    assert_eq!(send.len(), 1);
    api.report_effect_results(vec![effect_result(
        &send[0],
        NETWORK_EFFECT_RESULT_STATUS_FAILED,
    )]);
    assert!(api.drain_work(6, 10).effects.is_empty());
}

#[test]
fn pillar_bundle_chunking_wraps_complete_packets_at_two_hundred_fifty_votes() {
    let block_hash = H256::from_low_u64_be(91);
    let records = (1_u16..=251)
        .map(|index| pillar_record(&signed_pillar_vote(index as u8, 11, 91)))
        .collect();
    let chunks = validate_and_chunk_pillar_votes(records, 11, block_hash.into()).unwrap();
    assert_eq!(chunks.len(), 2);
    assert_eq!(chunks[0].vote_hashes.len(), 250);
    assert_eq!(chunks[1].vote_hashes.len(), 1);
    for (chunk, expected) in chunks.iter().zip([250, 1]) {
        let packet = Rlp::new(&chunk.payload_bytes);
        assert_eq!(packet.item_count().unwrap(), 1);
        let votes =
            decode_optimized_pillar_votes_bundle_rlp(packet.at(0).unwrap().as_raw()).unwrap();
        assert_eq!(votes.len(), expected);
    }
}

#[test]
fn pillar_native_payload_invariant_failure_queues_nothing() {
    let vote = signed_pillar_vote(0x48, 11, 92);
    let mut duplicate = pillar_record(&vote);
    duplicate.weight = 99;
    assert!(
        validate_and_chunk_pillar_votes(
            vec![pillar_record(&vote), duplicate],
            11,
            H256::from_low_u64_be(92).into(),
        )
        .is_err()
    );
    let mut api = ConsensusNetworkApi::with_pillar_schedule(10, 10);
    assert!(api.drain_work(6, 10).effects.is_empty());
}

#[test]
fn get_pillar_votes_codec_is_canonical_and_exact() {
    let hash = H256::from_low_u64_be(91);
    let encoded = encode_get_pillar_votes_bundle_packet(11, hash.into());
    let decoded = decode_get_pillar_votes_bundle_packet(&encoded).unwrap();
    assert_eq!(decoded.period, 11);
    assert_eq!(decoded.pillar_block_hash, hash.to_fixed_bytes());
    assert!(decode_get_pillar_votes_bundle_packet(&[0xc1, 0x0b]).is_err());
    let mut noncanonical = RlpStream::new_list(2);
    noncanonical.append_raw(&[0x81, 0x0b], 1);
    noncanonical.append(&hash);
    assert!(decode_get_pillar_votes_bundle_packet(&noncanonical.out()).is_err());
    let mut short_hash = RlpStream::new_list(2);
    short_hash.append(&11_u64);
    short_hash.append(&[7_u8; 31].as_slice());
    assert!(decode_get_pillar_votes_bundle_packet(&short_hash.out()).is_err());
}

#[test]
fn outbound_pillar_request_selects_exact_lane_and_builds_complete_packet() {
    let mut api = ConsensusNetworkApi::with_pillar_schedule(10, 10);
    let hash = H256::from_low_u64_be(91);
    let preparation = api
        .prepare_egress(
            NetworkEgressPrepareRequest {
                family: NETWORK_EGRESS_FAMILY_PILLAR_VOTES_REQUEST,
                transport_lane: 0,
                source_payload_id: 104,
                source_peer_id: [0; 64],
                rebroadcast: false,
                object_hash: hash.into(),
                payload_bytes: 11_u64.to_be_bytes().to_vec(),
                related_payload_bytes: 10_u64.to_be_bytes().to_vec(),
            },
            Vec::new(),
            Vec::new(),
            0,
        )
        .unwrap();
    assert!(preparation.probes.is_empty());
    let decision = api
        .plan_egress(NetworkEgressPlanRequest {
            token: preparation.token,
            peers: vec![
                NetworkEgressPeerSnapshot {
                    transport_lane: 5,
                    peer_id: peer(1),
                    pbft_chain_size: 12,
                    dag_level: 2,
                    ..Default::default()
                },
                NetworkEgressPeerSnapshot {
                    transport_lane: 6,
                    peer_id: peer(2),
                    pbft_chain_size: 13,
                    dag_level: 1,
                    ..Default::default()
                },
            ],
        })
        .unwrap();
    assert_eq!(decision.queued_effect_count, 1);
    let effect = api.drain_work(6, 10).effects.pop().unwrap();
    assert_eq!(effect.peer_id, peer(2));
    assert_eq!(
        effect.packet_kind,
        NETWORK_PACKET_KIND_GET_PILLAR_VOTES_BUNDLE
    );
    assert_eq!(
        decode_get_pillar_votes_bundle_packet(&effect.payload_bytes).unwrap(),
        GetPillarVotesBundleQuery {
            period: 11,
            pillar_block_hash: hash.into(),
        }
    );
}
