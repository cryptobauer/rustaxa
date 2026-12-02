//! Checks exact vote packet and bundle shaping, limits and peer-aware filtering.

use super::*;

#[test]
fn exact_pbft_vote_egress_filters_snapshot_and_builds_complete_packet() {
    let mut api = ConsensusNetworkApi::new();
    let vote = canonical_bundle_vote(0x42);
    let preparation = api
        .prepare_egress(
            NetworkEgressPrepareRequest {
                family: NETWORK_EGRESS_FAMILY_PBFT_VOTE,
                transport_lane: 6,
                source_payload_id: 91,
                source_peer_id: peer(1),
                rebroadcast: false,
                object_hash: [0; 32],
                payload_bytes: encode_pbft_vote_egress_packet(&vote.vote_rlp, None, 77),
                related_payload_bytes: Vec::new(),
            },
            Vec::new(),
            Vec::new(),
            77,
        )
        .unwrap();
    assert_eq!(preparation.probes.len(), 1);
    assert_eq!(
        preparation.probes[0].object_hash,
        vote.hash.to_fixed_bytes()
    );

    let decision = api
        .plan_egress(NetworkEgressPlanRequest {
            token: preparation.token,
            peers: vec![
                NetworkEgressPeerSnapshot {
                    peer_id: peer(1),
                    syncing: false,
                    known_probe_ids: Vec::new(),
                    ..Default::default()
                },
                NetworkEgressPeerSnapshot {
                    peer_id: peer(2),
                    syncing: true,
                    known_probe_ids: Vec::new(),
                    ..Default::default()
                },
                NetworkEgressPeerSnapshot {
                    peer_id: peer(3),
                    syncing: false,
                    known_probe_ids: vec![0],
                    ..Default::default()
                },
                NetworkEgressPeerSnapshot {
                    peer_id: peer(4),
                    syncing: false,
                    known_probe_ids: Vec::new(),
                    ..Default::default()
                },
            ],
        })
        .unwrap();
    assert_eq!(decision.queued_effect_count, 2);
    let sends = api.drain_work(6, 10).effects;
    assert_eq!(sends.len(), 1);
    assert_eq!(sends[0].kind, NETWORK_EFFECT_KIND_SEND_PACKET);
    assert_eq!(sends[0].peer_id, peer(4));
    let decoded = decode_pbft_vote_packet(&sends[0].payload_bytes).unwrap();
    assert_eq!(decoded.vote_rlp, vote.vote_rlp);
    assert!(decoded.pbft_block_rlp.is_none());
    api.report_effect_results(vec![effect_result(
        &sends[0],
        NETWORK_EFFECT_RESULT_STATUS_OK,
    )]);
    let marks = api.drain_work(6, 10).effects;
    assert_eq!(marks.len(), 1);
    assert_eq!(marks[0].kind, NETWORK_EFFECT_KIND_MARK_PEER_KNOWN);
    assert_eq!(marks[0].dependency_id, sends[0].effect_id);
    assert!(
        api.plan_egress(NetworkEgressPlanRequest {
            token: preparation.token,
            peers: Vec::new()
        })
        .is_err()
    );
}

#[test]
fn exact_bundle_egress_filters_members_before_native_reencoding() {
    let mut api = ConsensusNetworkApi::new();
    let votes = vec![canonical_bundle_vote(0x42), canonical_bundle_vote(0x43)];
    let first = inspect_canonical_pbft_vote(&votes[0].vote_rlp).unwrap();
    let bundle = build_optimized_pbft_vote_bundle(
        &votes,
        first.block_hash,
        first.period,
        first.round,
        first.step,
    )
    .unwrap();
    let preparation = api
        .prepare_egress(
            NetworkEgressPrepareRequest {
                family: NETWORK_EGRESS_FAMILY_PBFT_VOTES_BUNDLE,
                transport_lane: 6,
                source_payload_id: 92,
                source_peer_id: [0; 64],
                rebroadcast: false,
                object_hash: [0; 32],
                payload_bytes: bundle.bundle_rlp,
                related_payload_bytes: Vec::new(),
            },
            Vec::new(),
            Vec::new(),
            77,
        )
        .unwrap();
    assert_eq!(preparation.probes.len(), 2);
    api.plan_egress(NetworkEgressPlanRequest {
        token: preparation.token,
        peers: vec![NetworkEgressPeerSnapshot {
            peer_id: peer(5),
            syncing: false,
            known_probe_ids: vec![0],
            ..Default::default()
        }],
    })
    .unwrap();
    let send = api.drain_work(6, 10).effects;
    assert_eq!(send.len(), 1);
    let decoded = decode_pbft_votes_bundle_packet(&send[0].payload_bytes).unwrap();
    assert_eq!(decoded, vec![votes[1].vote_rlp.clone()]);
}

#[test]
fn application_bundle_egress_chunks_more_than_one_wire_packet() {
    let mut api = ConsensusNetworkApi::new();
    let vote = canonical_bundle_vote(0x42);
    let inspected = inspect_canonical_pbft_vote(&vote.vote_rlp).unwrap();
    let votes = vec![vote; MAX_VOTES_PER_BUNDLE_PACKET + 1];
    let bundle = build_optimized_pbft_vote_bundle(
        &votes,
        inspected.block_hash,
        inspected.period,
        inspected.round,
        inspected.step,
    )
    .unwrap();
    let preparation = api
        .prepare_egress(
            NetworkEgressPrepareRequest {
                family: NETWORK_EGRESS_FAMILY_PBFT_VOTES_BUNDLE,
                transport_lane: 6,
                source_payload_id: 93,
                source_peer_id: [0; 64],
                rebroadcast: false,
                object_hash: [0; 32],
                payload_bytes: bundle.bundle_rlp,
                related_payload_bytes: Vec::new(),
            },
            Vec::new(),
            Vec::new(),
            77,
        )
        .unwrap();
    assert_eq!(preparation.probes.len(), MAX_VOTES_PER_BUNDLE_PACKET + 1);
    api.plan_egress(NetworkEgressPlanRequest {
        token: preparation.token,
        peers: vec![NetworkEgressPeerSnapshot {
            peer_id: peer(5),
            syncing: false,
            known_probe_ids: Vec::new(),
            ..Default::default()
        }],
    })
    .unwrap();
    let sends = api.drain_work(6, 10).effects;
    assert_eq!(sends.len(), 2);
    assert_eq!(
        decode_pbft_votes_bundle_packet(&sends[0].payload_bytes)
            .unwrap()
            .len(),
        MAX_VOTES_PER_BUNDLE_PACKET
    );
    assert_eq!(
        decode_pbft_votes_bundle_packet(&sends[1].payload_bytes)
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn bundle_effect_limit_counts_every_chunk_send() {
    let mut api = ConsensusNetworkApi::new();
    let vote = canonical_bundle_vote(0x42);
    let vote_count = 2_047;
    let probes = (0..vote_count)
        .map(|probe_id| NetworkEgressProbe {
            probe_id: probe_id as u32,
            object_kind: NETWORK_OBJECT_KIND_PBFT_VOTE,
            object_hash: vote.hash.to_fixed_bytes(),
        })
        .collect::<Vec<_>>();
    api.pending_egress.insert(
        77,
        PendingNetworkEgress {
            transport_lane: 6,
            source_payload_id: 95,
            source_peer_id: [0; 64],
            rebroadcast: false,
            probes,
            payload: PendingNetworkEgressPayload::PbftVotesBundle {
                votes: vec![vote; vote_count],
                block_hash: H256::from(hash(0xA4)),
                period: 10,
                round: 3,
                step: 2,
            },
        },
    );
    let peers = (1..=32)
        .map(|id| NetworkEgressPeerSnapshot {
            peer_id: peer(id),
            syncing: false,
            known_probe_ids: Vec::new(),
            ..Default::default()
        })
        .collect();
    let error = api
        .plan_egress(NetworkEgressPlanRequest { token: 77, peers })
        .unwrap_err();
    assert!(error.to_string().contains("NETWORK_EGRESS_EFFECT_LIMIT"));
    assert!(api.pending_effects.is_empty());
}
