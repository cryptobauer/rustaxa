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
