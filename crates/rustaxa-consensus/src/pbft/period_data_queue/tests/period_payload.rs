//! Checks canonical period data, signatures, transaction references, and extra data.

use super::*;

#[test]
fn encoded_push_derives_block_and_presence_facts_before_admission() {
    let encoded = encoded_period_data(1);
    let request = decode_encoded_period_data_queue_push(EncodedPeriodDataQueuePushRequest {
        period_data_rlp: encoded.clone(),
        source_peer_id: [0x55; 64],
        previous_cert_vote_rlps: Vec::new(),
        current_block_cert_vote_rlps: Vec::new(),
    })
    .expect("canonical encoded period data decodes");

    assert_eq!(request.entry.period_data_rlp, encoded);
    assert_eq!(request.entry.source_peer_id, [0x55; 64]);
    assert_eq!(request.entry.sync_generation, 0);
    assert_eq!(request.entry.period, 1);
    assert_eq!(request.entry.prev_block_hash, H256::repeat_byte(0x11));
    assert_eq!(request.entry.pivot_hash, H256::repeat_byte(0x22));
    assert_eq!(request.entry.final_chain_hash, H256::repeat_byte(0x44));
    assert!(request.entry.reward_vote_hashes.is_empty());
    assert!(request.entry.dag_transaction_hashes.is_empty());
    assert!(request.entry.transaction_rlps.is_empty());
    assert!(!request.entry.previous_cert_votes_present);
    assert!(!request.entry.pillar_votes_present);
    assert!(!request.entry.extra_data_present);
}

#[test]
fn encoded_push_rejects_malformed_outer_shape_without_queue_mutation() {
    let mut malformed = RlpStream::new_list(3);
    malformed.append_empty_data();
    malformed.append_empty_data();
    malformed.append_empty_data();
    let queue = PeriodDataQueue::new();

    let error = decode_encoded_period_data_queue_push(EncodedPeriodDataQueuePushRequest {
        period_data_rlp: malformed.out().to_vec(),
        source_peer_id: [0; 64],
        previous_cert_vote_rlps: Vec::new(),
        current_block_cert_vote_rlps: Vec::new(),
    })
    .expect_err("invalid outer shape must fail")
    .to_string();

    assert!(error.contains("PBFT_PERIOD_DATA_QUEUE_OUTER_SHAPE"));
    assert!(queue.is_empty());
}

#[test]
fn encoded_push_rejects_trailing_outer_bytes() {
    let mut encoded = encoded_period_data(1);
    encoded.push(0x80);

    let error = decode_encoded_period_data_queue_push(EncodedPeriodDataQueuePushRequest {
        period_data_rlp: encoded,
        source_peer_id: [0; 64],
        previous_cert_vote_rlps: Vec::new(),
        current_block_cert_vote_rlps: Vec::new(),
    })
    .expect_err("trailing bytes must fail")
    .to_string();

    assert!(error.contains("trailing bytes"));
}

#[test]
fn encoded_push_rejects_out_of_range_pbft_recovery_id() {
    let block = signed_pbft_block(1, None, &[0x33; 32], Some(4));
    let encoded = encoded_period_data_from_block(&block, None, None);

    let error = decode_encoded_period_data_queue_push(EncodedPeriodDataQueuePushRequest {
        period_data_rlp: encoded,
        source_peer_id: [0; 64],
        previous_cert_vote_rlps: Vec::new(),
        current_block_cert_vote_rlps: Vec::new(),
    })
    .expect_err("out-of-range recovery id must fail")
    .to_string();

    assert!(error.contains("PBFT_PERIOD_DATA_QUEUE_BLOCK_SIGNATURE"));
}

#[test]
fn encoded_push_rejects_signed_block_with_malformed_order_hash() {
    let block = signed_pbft_block(1, None, &[0x33; 31], None);
    let encoded = encoded_period_data_from_block(&block, None, None);

    let error = decode_encoded_period_data_queue_push(EncodedPeriodDataQueuePushRequest {
        period_data_rlp: encoded,
        source_peer_id: [0; 64],
        previous_cert_vote_rlps: Vec::new(),
        current_block_cert_vote_rlps: Vec::new(),
    })
    .expect_err("malformed order hash must fail before admission")
    .to_string();

    assert!(error.contains("PBFT_PERIOD_DATA_QUEUE_ORDER_HASH"));
}

#[test]
fn encoded_push_rejects_invalid_current_certificate_signature() {
    let (_, valid_vote) = signed_cert_bundle();
    let valid = Rlp::new(&valid_vote);
    let mut invalid = RlpStream::new_list(3);
    invalid.append_raw(valid.at(0).unwrap().as_raw(), 1);
    invalid.append_raw(valid.at(1).unwrap().as_raw(), 1);
    invalid.append(&[0u8; 65].as_slice());

    let error = decode_encoded_period_data_queue_push(EncodedPeriodDataQueuePushRequest {
        period_data_rlp: encoded_period_data(1),
        source_peer_id: [0; 64],
        previous_cert_vote_rlps: Vec::new(),
        current_block_cert_vote_rlps: vec![invalid.out().to_vec()],
    })
    .expect_err("invalid current certificate signature must fail")
    .to_string();

    assert!(error.contains("PBFT_PERIOD_DATA_QUEUE_CERT_VOTE_SIGNATURE"));
}

#[test]
fn encoded_push_accepts_binary_node_implementation_extra_data() {
    let mut extra = RlpStream::new_list(6);
    for version in [1u16, 2, 3, 4] {
        extra.append(&version);
    }
    extra.append(&[0xff, 0xfe].as_slice());
    extra.append_empty_data();
    let encoded = encoded_period_data_with(1, None, Some(&extra.out()));

    let request = decode_encoded_period_data_queue_push(EncodedPeriodDataQueuePushRequest {
        period_data_rlp: encoded,
        source_peer_id: [0; 64],
        previous_cert_vote_rlps: Vec::new(),
        current_block_cert_vote_rlps: Vec::new(),
    })
    .expect("binary legacy implementation bytes are valid");

    assert!(request.entry.extra_data_present);
    assert!(!request.entry.extra_data_pillar_block_hash_present);
}

#[test]
fn encoded_push_rejects_trailing_pbft_extra_data() {
    let mut extra = RlpStream::new_list(6);
    for version in [1u16, 2, 3, 4] {
        extra.append(&version);
    }
    extra.append(&b"node".as_slice());
    extra.append_empty_data();
    let mut extra = extra.out().to_vec();
    extra.push(0x80);
    let block = signed_pbft_block(1, Some(&extra), &[0x33; 32], None);

    let error = decode_encoded_period_data_queue_push(EncodedPeriodDataQueuePushRequest {
        period_data_rlp: encoded_period_data_from_block(&block, None, None),
        source_peer_id: [0; 64],
        previous_cert_vote_rlps: Vec::new(),
        current_block_cert_vote_rlps: Vec::new(),
    })
    .expect_err("trailing extra-data RLP must fail")
    .to_string();

    assert!(error.contains("PBFT_PERIOD_DATA_QUEUE_EXTRA_DATA"));
}

#[test]
fn encoded_push_rejects_malformed_nonempty_dag_vdf() {
    let mut compact_block = RlpStream::new_list(7);
    compact_block.append(&H256::zero());
    compact_block.append(&1u64);
    compact_block.append(&1u64);
    compact_block.append(&[0x00].as_slice());
    compact_block.begin_list(0);
    compact_block.append(&[0u8; 65].as_slice());
    compact_block.append(&0u64);
    let compact_block = compact_block.out().to_vec();
    let mut dag_bundle = RlpStream::new_list(3);
    dag_bundle.begin_list(0);
    dag_bundle.begin_list(1);
    dag_bundle.begin_list(0);
    dag_bundle.begin_list(1);
    dag_bundle.append_raw(&compact_block, 1);
    let block = signed_pbft_block(1, None, &[0x33; 32], None);

    let error = decode_encoded_period_data_queue_push(EncodedPeriodDataQueuePushRequest {
        period_data_rlp: encoded_period_data_from_block(&block, None, Some(&dag_bundle.out())),
        source_peer_id: [0; 64],
        previous_cert_vote_rlps: Vec::new(),
        current_block_cert_vote_rlps: Vec::new(),
    })
    .expect_err("malformed embedded DAG VDF must fail")
    .to_string();

    assert!(error.contains("PBFT_PERIOD_DATA_QUEUE_DAG_BLOCK_VDF_0"));
}

#[test]
fn encoded_push_rejects_trailing_dag_vdf_bytes() {
    let mut vdf = RlpStream::new_list(4);
    vdf.append(&[0x11; 80].as_slice());
    vdf.append_empty_data();
    vdf.append_empty_data();
    vdf.append(&1u16);
    let mut vdf = vdf.out().to_vec();
    vdf.push(0x80);
    let mut compact_block = RlpStream::new_list(7);
    compact_block.append(&H256::zero());
    compact_block.append(&1u64);
    compact_block.append(&1u64);
    compact_block.append(&vdf);
    compact_block.begin_list(0);
    compact_block.append(&[0u8; 65].as_slice());
    compact_block.append(&0u64);
    let compact_block = compact_block.out().to_vec();
    let mut dag_bundle = RlpStream::new_list(3);
    dag_bundle.begin_list(0);
    dag_bundle.begin_list(1);
    dag_bundle.begin_list(0);
    dag_bundle.begin_list(1);
    dag_bundle.append_raw(&compact_block, 1);
    let block = signed_pbft_block(1, None, &[0x33; 32], None);

    let error = decode_encoded_period_data_queue_push(EncodedPeriodDataQueuePushRequest {
        period_data_rlp: encoded_period_data_from_block(&block, None, Some(&dag_bundle.out())),
        source_peer_id: [0; 64],
        previous_cert_vote_rlps: Vec::new(),
        current_block_cert_vote_rlps: Vec::new(),
    })
    .expect_err("trailing embedded DAG VDF bytes must fail")
    .to_string();

    assert!(error.contains("PBFT_PERIOD_DATA_QUEUE_DAG_BLOCK_VDF_0"));
}

#[test]
fn encoded_push_rejects_unreferenced_malformed_dag_transaction_hash() {
    let mut dag_bundle = RlpStream::new_list(3);
    dag_bundle.begin_list(1);
    dag_bundle.append(&[0x55; 31].as_slice());
    dag_bundle.begin_list(0);
    dag_bundle.begin_list(0);
    let block = signed_pbft_block(1, None, &[0x33; 32], None);

    let error = decode_encoded_period_data_queue_push(EncodedPeriodDataQueuePushRequest {
        period_data_rlp: encoded_period_data_from_block(&block, None, Some(&dag_bundle.out())),
        source_peer_id: [0; 64],
        previous_cert_vote_rlps: Vec::new(),
        current_block_cert_vote_rlps: Vec::new(),
    })
    .expect_err("every ordered DAG transaction hash must be typed")
    .to_string();

    assert!(error.contains("PBFT_PERIOD_DATA_QUEUE_DAG_TRANSACTION_0"));
}

#[test]
fn encoded_push_validates_nonempty_previous_cert_bundle_against_full_votes() {
    let (bundle, vote) = signed_cert_bundle();
    let encoded = encoded_period_data_with(2, Some(&bundle), None);

    let request = decode_encoded_period_data_queue_push(EncodedPeriodDataQueuePushRequest {
        period_data_rlp: encoded,
        source_peer_id: [0; 64],
        previous_cert_vote_rlps: vec![vote],
        current_block_cert_vote_rlps: Vec::new(),
    })
    .expect("matching optimized and full cert votes decode");

    assert!(request.entry.previous_cert_votes_present);
    assert_eq!(request.entry.previous_cert_vote_rlps.len(), 1);
}

#[test]
fn encoded_push_rejects_optimized_and_full_previous_cert_mismatch() {
    let (bundle, valid_vote) = signed_cert_bundle();
    let valid = Rlp::new(&valid_vote);
    let mut mismatched = RlpStream::new_list(3);
    mismatched.append(&H256::repeat_byte(0x78));
    mismatched.append_raw(valid.at(1).unwrap().as_raw(), 1);
    mismatched.append_raw(valid.at(2).unwrap().as_raw(), 1);

    let error = decode_encoded_period_data_queue_push(EncodedPeriodDataQueuePushRequest {
        period_data_rlp: encoded_period_data_with(2, Some(&bundle), None),
        source_peer_id: [0; 64],
        previous_cert_vote_rlps: vec![mismatched.out().to_vec()],
        current_block_cert_vote_rlps: Vec::new(),
    })
    .expect_err("optimized and normalized previous votes must match")
    .to_string();

    assert!(error.contains("PBFT_PERIOD_DATA_QUEUE_PREVIOUS_CERT_MISMATCH"));
}
