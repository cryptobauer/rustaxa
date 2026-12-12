//! Checks transaction decoding, known admissions and gossip dependencies.

use super::*;

#[test]
fn transaction_packet_decoder_preserves_members_and_rejects_bad_shape() {
    let mut packet = RlpStream::new_list(2);
    packet.begin_list(1);
    packet.append_raw(&[0x01], 1);
    packet.begin_list(1);
    packet.append(&H256::from([7; 32]));
    let (transactions, hashes) = decode_transaction_packet(&packet.out()).unwrap();
    assert_eq!(transactions, vec![vec![0x01]]);
    assert_eq!(hashes, vec![[7; 32]]);
    assert!(matches!(
        decode_transaction_packet(&[0xc0]),
        Err(TransactionPacketDecodeError::Malformed)
    ));
}

#[test]
fn known_transaction_packet_member_is_benign_without_regossip() {
    let report = TransactionPacketIngressReport {
        submission: crate::PublicTransactionSubmissionReport {
            transaction_hash: H256::from([9; 32]),
            accepted: false,
            message: "Transaction already in transactions pool".to_owned(),
            verification_status:
                crate::transaction_manager::TransactionManagerVerifyTransactionStatus::Accepted,
            queue_status: Some(TransactionQueueInsertStatus::Known),
            transaction_observed: false,
        },
        peer_id: peer(3),
        observe_transaction: false,
        transaction_rlp: vec![0x01],
    };

    assert!(transaction_packet_member_is_benign(&report));
    assert!(!report.observe_transaction);
}

#[test]
fn transaction_gossip_known_marks_depend_on_successful_send() {
    let mut api = ConsensusNetworkApi::new();
    let decision = api.enqueue_transaction_gossip(
        6,
        77,
        vec![(peer(4), Vec::new())],
        vec![TransactionGossipAccount {
            sender: [3; 20].into(),
            transactions: vec![crate::TransactionGossipEntry {
                hash: H256::from([5; 32]),
                transaction_rlp: vec![0x01],
            }],
        }],
    );
    assert_eq!(decision.queued_effect_count, 2);
    let send = api.drain_work(6, 10).effects;
    assert_eq!(send.len(), 1);
    assert_eq!(send[0].kind, NETWORK_EFFECT_KIND_SEND_PACKET);
    let failed = effect_result(&send[0], NETWORK_EFFECT_RESULT_STATUS_FAILED);
    assert_eq!(api.report_effect_results(vec![failed]).status, 0);
    assert!(api.drain_work(6, 10).effects.is_empty());
}

#[test]
fn transaction_gossip_preserves_unknown_member_order_for_each_peer() {
    let mut api = ConsensusNetworkApi::new();
    let decision = api.enqueue_transaction_gossip(
        6,
        77,
        vec![(peer(4), vec![[2; 32]]), (peer(5), vec![[1; 32]])],
        vec![TransactionGossipAccount {
            sender: [3; 20].into(),
            transactions: (1..=3)
                .map(|id| crate::TransactionGossipEntry {
                    hash: H256::from([id; 32]),
                    transaction_rlp: vec![id],
                })
                .collect(),
        }],
    );
    assert_eq!(decision.queued_effect_count, 6);
    let sends = api.drain_work(6, 10).effects;
    assert_eq!(sends.len(), 2);
    for (send, (recipient, first)) in sends.iter().zip([(4, 1), (5, 2)]) {
        assert_eq!(send.peer_id, peer(recipient));
        assert_eq!(send.payload_bytes, [0xc4, 0xc2, first, 3, 0xc0]);
    }
    let results = vec![
        effect_result(&sends[0], NETWORK_EFFECT_RESULT_STATUS_OK),
        effect_result(&sends[1], NETWORK_EFFECT_RESULT_STATUS_FAILED),
    ];
    assert_eq!(api.report_effect_results(results).status, 0);
    let marks = api.drain_work(6, 10).effects;
    assert_eq!(marks.len(), 2);
    for (mark, id) in marks.iter().zip([1, 3]) {
        assert_eq!(mark.kind, NETWORK_EFFECT_KIND_MARK_PEER_KNOWN);
        assert_eq!(mark.peer_id, peer(4));
        assert_eq!(mark.object_hash, [id; 32]);
    }
}

#[test]
fn transaction_gossip_validates_ids_and_uses_the_last_probe_for_a_repeated_hash() {
    let mut api = ConsensusNetworkApi::new();
    let prepare = |api: &mut ConsensusNetworkApi| {
        api.prepare_egress(
            NetworkEgressPrepareRequest {
                family: NETWORK_EGRESS_FAMILY_TRANSACTION_GOSSIP,
                transport_lane: 6,
                source_payload_id: 99,
                source_peer_id: peer(0),
                rebroadcast: false,
                object_hash: [0; 32],
                payload_bytes: Vec::new(),
                related_payload_bytes: Vec::new(),
            },
            vec![TransactionGossipAccount {
                sender: [3; 20].into(),
                transactions: [1, 2, 1]
                    .into_iter()
                    .map(|id| crate::TransactionGossipEntry {
                        hash: H256::from([id; 32]),
                        transaction_rlp: vec![id],
                    })
                    .collect(),
            }],
            Vec::new(),
            77,
        )
        .unwrap()
        .token
    };
    let snapshot = |id, known_probe_ids| NetworkEgressPeerSnapshot {
        peer_id: peer(id),
        known_probe_ids,
        ..Default::default()
    };
    for (ids, message) in [
        (vec![1, 1], "NETWORK_EGRESS_DUPLICATE_PROBE"),
        (vec![3], "NETWORK_EGRESS_UNKNOWN_PROBE"),
    ] {
        let token = prepare(&mut api);
        let error = api
            .plan_egress(NetworkEgressPlanRequest {
                token,
                peers: vec![snapshot(1, vec![]), snapshot(2, ids)],
            })
            .unwrap_err();
        assert_eq!(error.to_string(), message);
        assert!(api.drain_work(6, 10).effects.is_empty());
        let stale = api
            .plan_egress(NetworkEgressPlanRequest {
                token,
                peers: vec![],
            })
            .unwrap_err();
        assert_eq!(stale.to_string(), "NETWORK_EGRESS_STALE_TOKEN");
    }
    let token = prepare(&mut api);
    api.plan_egress(NetworkEgressPlanRequest {
        token,
        peers: vec![
            snapshot(1, vec![1, 0]),
            snapshot(2, vec![2]),
            snapshot(3, vec![2, 1]),
        ],
    })
    .unwrap();
    let sends = api.drain_work(6, 10).effects;
    assert_eq!(sends.len(), 2);
    for (id, expected) in [(1, vec![vec![1], vec![1]]), (2, vec![vec![2]])] {
        let send = sends.iter().find(|send| send.peer_id == peer(id)).unwrap();
        assert_eq!(
            decode_transaction_packet(&send.payload_bytes).unwrap().0,
            expected
        );
    }
}
