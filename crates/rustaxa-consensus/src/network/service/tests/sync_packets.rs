//! Checks PBFT sync admission, transport encodings and egress report ordering.

use super::*;

#[test]
fn pbft_sync_precheck_classifies_accepted_and_duplicate_packets() {
    let accepted = classify_test_pbft_sync_packet(
        decoded_pbft_sync_packet(1, H256::zero(), None, None),
        false,
        0,
        H256::zero(),
        u64::MAX,
    );
    assert_eq!(accepted.status, NETWORK_INGRESS_STATUS_ACCEPTED);

    let duplicate = classify_test_pbft_sync_packet(
        decoded_pbft_sync_packet(1, H256::zero(), None, None),
        true,
        0,
        H256::zero(),
        u64::MAX,
    );
    assert_eq!(
        duplicate.status,
        NETWORK_INGRESS_STATUS_PBFT_SYNC_DUPLICATE_BLOCK
    );
}

#[test]
fn pbft_sync_precheck_classifies_sync_complete_and_unexpected_period() {
    let block = signed_pbft_sync_block(1, H256::zero());
    let link = PbftBlockLink::try_from(SignedPbftBlockRlp::new(&block)).unwrap();
    let current_bundle = optimized_bundle(link.block_hash.into(), 1, 0, 1, 0x71);
    let complete = classify_test_pbft_sync_packet(
        decoded_pbft_sync_packet(1, H256::zero(), None, Some(&current_bundle)),
        false,
        1,
        H256::zero(),
        u64::MAX,
    );
    assert_eq!(complete.status, NETWORK_INGRESS_STATUS_PBFT_SYNC_COMPLETE);

    let unexpected = classify_test_pbft_sync_packet(
        decoded_pbft_sync_packet(1, H256::zero(), None, None),
        false,
        4,
        H256::zero(),
        u64::MAX,
    );
    assert_eq!(
        unexpected.status,
        NETWORK_INGRESS_STATUS_PBFT_SYNC_UNEXPECTED_PERIOD
    );
}

#[test]
fn pbft_sync_precheck_preserves_duplicate_and_drop_before_signature_recovery() {
    let block = signed_pbft_sync_block(1, H256::zero());
    let link = PbftBlockLink::try_from(SignedPbftBlockRlp::new(&block)).unwrap();
    let invalid_bundle = structurally_valid_unrecoverable_bundle(link.block_hash, 1);

    let duplicate = classify_test_pbft_sync_packet(
        decoded_pbft_sync_packet(1, H256::zero(), None, Some(&invalid_bundle)),
        true,
        0,
        H256::zero(),
        u64::MAX,
    );
    assert_eq!(
        duplicate.status,
        NETWORK_INGRESS_STATUS_PBFT_SYNC_DUPLICATE_BLOCK
    );

    let unexpected = classify_test_pbft_sync_packet(
        decoded_pbft_sync_packet(1, H256::zero(), None, Some(&invalid_bundle)),
        false,
        4,
        H256::zero(),
        u64::MAX,
    );
    assert_eq!(
        unexpected.status,
        NETWORK_INGRESS_STATUS_PBFT_SYNC_UNEXPECTED_PERIOD
    );

    let accepted_height = classify_test_pbft_sync_packet(
        decoded_pbft_sync_packet(1, H256::zero(), None, Some(&invalid_bundle)),
        false,
        0,
        H256::zero(),
        u64::MAX,
    );
    assert_eq!(
        accepted_height.status,
        NETWORK_INGRESS_STATUS_PBFT_SYNC_MALICIOUS
    );
    assert_eq!(
        accepted_height.error_code,
        ERROR_PBFT_SYNC_PACKET_CERT_SIGNATURE
    );
}

#[test]
fn pbft_sync_precheck_classifies_certificate_hash_mismatches_as_malicious() {
    let wrong_current = optimized_bundle(hash(0x91), 1, 0, 1, 0x72);
    let current = classify_test_pbft_sync_packet(
        decoded_pbft_sync_packet(1, H256::zero(), None, Some(&wrong_current)),
        false,
        0,
        H256::zero(),
        u64::MAX,
    );
    assert_eq!(current.status, NETWORK_INGRESS_STATUS_PBFT_SYNC_MALICIOUS);
    assert_eq!(current.error_code, ERROR_PBFT_SYNC_PACKET_CURRENT_CERT_HASH);

    let previous_bundle = optimized_bundle(hash(0x92), 1, 0, 1, 0x73);
    let previous = classify_test_pbft_sync_packet(
        decoded_pbft_sync_packet(2, H256::zero(), Some(&previous_bundle), None),
        false,
        1,
        H256::zero(),
        u64::MAX,
    );
    assert_eq!(previous.status, NETWORK_INGRESS_STATUS_PBFT_SYNC_MALICIOUS);
    assert_eq!(
        previous.error_code,
        ERROR_PBFT_SYNC_PACKET_PREVIOUS_CERT_HASH
    );
}

#[test]
fn pbft_sync_precheck_classifies_pillar_schedule_and_order_hash_as_malicious() {
    let schedule = classify_test_pbft_sync_packet(
        decoded_pbft_sync_packet(1, H256::zero(), None, None),
        false,
        0,
        H256::zero(),
        1,
    );
    assert_eq!(schedule.status, NETWORK_INGRESS_STATUS_PBFT_SYNC_MALICIOUS);
    assert_eq!(schedule.error_code, ERROR_PBFT_SYNC_PACKET_PILLAR_SCHEDULE);

    let order = classify_test_pbft_sync_packet(
        decoded_pbft_sync_packet(1, H256::repeat_byte(0x44), None, None),
        false,
        0,
        H256::zero(),
        u64::MAX,
    );
    assert_eq!(order.status, NETWORK_INGRESS_STATUS_PBFT_SYNC_MALICIOUS);
    assert_eq!(order.error_code, ERROR_PBFT_SYNC_PACKET_ORDER_HASH);
}

#[test]
fn get_pbft_sync_request_requires_exact_canonical_one_field_rlp() {
    let mut canonical = RlpStream::new_list(1);
    canonical.append(&12u64);
    assert_eq!(decode_get_pbft_sync_request(&canonical.out()), Some(12));

    assert_eq!(decode_get_pbft_sync_request(&[0xc0]), None);
    assert_eq!(decode_get_pbft_sync_request(&[0xc2, 0x81, 0x01]), None);
    let mut extra = RlpStream::new_list(2);
    extra.append(&12u64);
    extra.append(&13u64);
    assert_eq!(decode_get_pbft_sync_request(&extra.out()), None);
}

#[test]
fn pbft_sync_and_proposal_packet_encoders_match_full_wire_shapes() {
    let period_data = [0xc2, 0x01, 0x02];
    let packet = encode_pbft_sync_packet(true, &period_data, None);
    let decoded = Rlp::new(&packet);
    assert_eq!(decoded.item_count().unwrap(), 3);
    assert!(decoded.val_at::<bool>(0).unwrap());
    assert_eq!(decoded.at(1).unwrap().as_raw(), period_data);
    assert_eq!(decoded.val_at::<u8>(2).unwrap(), 0);

    let proposals = (0..21)
        .map(|period| crate::proposed_blocks::ProposedBlockEntry {
            period,
            block_hash: H256::from_low_u64_be(period),
            pivot_hash: H256::zero(),
            block_rlp: vec![0xc1, period as u8],
            is_valid: false,
        })
        .collect();
    let bundles = encode_proposed_block_bundles(proposals);
    assert_eq!(bundles.len(), 3);
    assert_eq!(
        Rlp::new(&bundles[0]).at(0).unwrap().item_count().unwrap(),
        10
    );
    assert_eq!(
        Rlp::new(&bundles[1]).at(0).unwrap().item_count().unwrap(),
        10
    );
    assert_eq!(
        Rlp::new(&bundles[2]).at(0).unwrap().item_count().unwrap(),
        1
    );
}

#[test]
fn pbft_sync_egress_queues_sync_clear_then_proposals_independently() {
    let mut api = ConsensusNetworkApi::new();
    let request = NetworkGetPbftSyncRequest {
        tarcap_version: 6,
        peer_id: peer(7),
        request_rlp: vec![0xc1, 0x01],
        source_payload_id: 99,
    };
    let decision = api.enqueue_pbft_sync_egress_effects(
        request,
        1,
        vec![vec![0xc1, 1], vec![0xc1, 2]],
        vec![vec![0xc1, 3]],
        true,
        NETWORK_INGRESS_STATUS_ACCEPTED,
        ERROR_NONE,
    );
    assert_eq!(decision.queued_effect_count, 4);
    let effects = api.drain_work(6, 10).effects;
    assert_eq!(effects.len(), 4);
    assert_eq!(effects[0].packet_kind, NETWORK_PACKET_KIND_PBFT_SYNC);
    assert_eq!(effects[1].packet_kind, NETWORK_PACKET_KIND_PBFT_SYNC);
    assert_eq!(effects[2].kind, NETWORK_EFFECT_KIND_CLEAR_PEER_SYNCING);
    assert_eq!(effects[2].dependency_id, 0);
    assert_eq!(
        effects[3].packet_kind,
        NETWORK_PACKET_KIND_PBFT_BLOCKS_BUNDLE
    );
    assert_eq!(effects[3].dependency_id, 0);

    let mut missing_api = ConsensusNetworkApi::new();
    let missing_request = NetworkGetPbftSyncRequest {
        tarcap_version: 6,
        peer_id: peer(9),
        request_rlp: vec![0xc1, 0x01],
        source_payload_id: 100,
    };
    let missing = missing_api.enqueue_pbft_sync_egress_effects(
        missing_request,
        1,
        vec![vec![0xc1, 1]],
        vec![vec![0xc1, 3]],
        false,
        NETWORK_INGRESS_STATUS_PBFT_SYNC_PERIOD_DATA_MISSING,
        ERROR_PBFT_SYNC_PERIOD_DATA_MISSING,
    );
    assert_eq!(
        missing.status,
        NETWORK_INGRESS_STATUS_PBFT_SYNC_PERIOD_DATA_MISSING
    );
    assert_eq!(missing.queued_effect_count, 2);
    let missing_effects = missing_api.drain_work(6, 10).effects;
    assert_eq!(missing_effects.len(), 2);
    assert_eq!(
        missing_effects[0].packet_kind,
        NETWORK_PACKET_KIND_PBFT_SYNC
    );
    assert_eq!(
        missing_effects[1].packet_kind,
        NETWORK_PACKET_KIND_PBFT_BLOCKS_BUNDLE
    );
}

#[test]
fn malformed_pbft_sync_request_reports_then_dependently_disconnects() {
    let mut api = ConsensusNetworkApi::new();
    let request = NetworkGetPbftSyncRequest {
        tarcap_version: 6,
        peer_id: peer(8),
        request_rlp: vec![0xc0],
        source_payload_id: 101,
    };
    let decision = api.reject_invalid_pbft_sync_request(
        &request,
        0,
        NETWORK_INGRESS_STATUS_PBFT_SYNC_MALFORMED_REQUEST,
        ERROR_PBFT_SYNC_MALFORMED_REQUEST,
    );
    assert_eq!(decision.queued_effect_count, 2);
    let report = api.drain_work(6, 10).effects;
    assert_eq!(report.len(), 1);
    assert_eq!(report[0].kind, NETWORK_EFFECT_KIND_REPORT_PEER);
    assert_eq!(
        report[0].reason_code,
        NETWORK_REASON_INVALID_PBFT_SYNC_REQUEST
    );
    let result = effect_result(&report[0], NETWORK_EFFECT_RESULT_STATUS_OK);
    assert_eq!(api.report_effect_results(vec![result]).status, 0);
    let disconnect = api.drain_work(6, 10).effects;
    assert_eq!(disconnect.len(), 1);
    assert_eq!(disconnect[0].kind, NETWORK_EFFECT_KIND_DISCONNECT_PEER);
    assert_eq!(disconnect[0].dependency_id, report[0].effect_id);
}
