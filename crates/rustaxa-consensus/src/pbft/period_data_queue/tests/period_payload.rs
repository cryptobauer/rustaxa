//! Checks canonical period data, signatures, transaction references, and extra data.

use super::*;

use crate::pbft::chain::PbftChainService;
use crate::pbft::manager::{
    PbftManagerService, PbftManagerStorageStartupFact, create_pbft_manager_runtime_from_storage,
};
use rustaxa_storage::{Config, Storage};
use std::sync::Arc;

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
    let error = decode_encoded_period_data_queue_push(EncodedPeriodDataQueuePushRequest {
        period_data_rlp: encoded_period_data(1),
        source_peer_id: [0; 64],
        previous_cert_vote_rlps: Vec::new(),
        current_block_cert_vote_rlps: vec![invalid_certificate_signature(&valid_vote)],
    })
    .expect_err("invalid current certificate signature must fail")
    .to_string();

    assert!(error.contains("PBFT_PERIOD_DATA_QUEUE_CERT_VOTE_SIGNATURE"));
}

fn invalid_certificate_signature(vote_rlp: &[u8]) -> Vec<u8> {
    let vote = Rlp::new(vote_rlp);
    let mut invalid = RlpStream::new_list(3);
    invalid.append_raw(vote.at(0).unwrap().as_raw(), 1);
    invalid.append_raw(vote.at(1).unwrap().as_raw(), 1);
    invalid.append(&[0u8; 65].as_slice());
    invalid.out().to_vec()
}

#[test]
fn encoded_push_pops_valid_replacement_after_certificate_rejection() {
    let directory = tempfile::tempdir().unwrap();
    let storage = Arc::new(Storage::new(Config::new(directory.path().to_path_buf())).unwrap());
    let startup = PbftManagerStorageStartupFact {
        current_period: 1,
        cacti_active_at_chain_size: false,
        genesis_lambda_ms: 1_000,
        cacti_lambda_max_ms: 1_500,
        cacti_lambda_default_ms: 500,
        cacti_block: 10,
        max_exponential_lambda_ms: 60_000,
        max_steps: 13,
        deadline_ms: 1_000,
        polling_interval_ms: 100,
    };
    let chain = PbftChainService::restore(storage.clone()).unwrap();
    let runtime = create_pbft_manager_runtime_from_storage(&storage, startup).unwrap();
    let queue = PbftManagerService::new(runtime.clone(), storage.clone(), chain.clone());
    let control = PbftManagerService::new(runtime, storage, chain);

    let first_block = signed_pbft_block(1, None, &[0x33; 32], None);
    let (previous_cert_bundle, previous_vote) = signed_cert_bundle_for(1, keccak256(&first_block));
    let prefix = EncodedPeriodDataQueuePushRequest {
        period_data_rlp: encoded_period_data_from_block(&first_block, None, None),
        source_peer_id: [0x55; 64],
        previous_cert_vote_rlps: Vec::new(),
        current_block_cert_vote_rlps: vec![previous_vote.clone()],
    };
    for manager in [&queue, &control] {
        assert!(
            manager
                .push_encoded_period_data_queue(prefix.clone())
                .unwrap()
                .accepted
        );
    }

    let period = 2;
    let block = signed_pbft_block(period, None, &[0x33; 32], None);
    let (_, current_vote) = signed_cert_bundle_for(period, keccak256(&block));

    let replacement = EncodedPeriodDataQueuePushRequest {
        period_data_rlp: encoded_period_data_from_block(&block, Some(&previous_cert_bundle), None),
        source_peer_id: [0x55; 64],
        previous_cert_vote_rlps: vec![previous_vote.clone()],
        current_block_cert_vote_rlps: vec![current_vote.clone()],
    };
    let malformed = EncodedPeriodDataQueuePushRequest {
        current_block_cert_vote_rlps: vec![invalid_certificate_signature(&current_vote)],
        ..replacement.clone()
    };

    assert!(!queue.lock().period_data_queue.is_empty());
    assert!(!control.lock().period_data_queue.is_empty());
    let error = queue.push_encoded_period_data_queue(malformed).unwrap_err();
    assert_eq!(
        error.to_string(),
        "PBFT_PERIOD_DATA_QUEUE_CERT_VOTE_SIGNATURE_0"
    );
    {
        let queue = queue.lock();
        let control = control.lock();
        let queue = &queue.period_data_queue;
        let control = &control.period_data_queue;
        assert_eq!(
            queue.snapshot(0, 1, H256::zero()),
            control.snapshot(0, 1, H256::zero())
        );
        assert_eq!(queue.last_entry(), control.last_entry());
        assert_eq!(queue.certified_front(), control.certified_front());
    }

    let pushed = queue
        .push_encoded_period_data_queue(replacement.clone())
        .unwrap();
    let control_pushed = control.push_encoded_period_data_queue(replacement).unwrap();
    assert_eq!(pushed, control_pushed);
    assert!(pushed.accepted);
    assert_eq!(pushed.current_period, period);
    assert_eq!(pushed.effective_size, 2);

    let mut queue = queue.lock();
    let mut control = control.lock();
    for (expected_period, expected_vote) in [(1, previous_vote), (period, current_vote)] {
        let popped = queue.period_data_queue.pop().unwrap();
        assert_eq!(popped, control.period_data_queue.pop().unwrap());
        assert_eq!(popped.entry_period, expected_period);
        assert_eq!(popped.cert_vote_rlps, vec![expected_vote]);
        assert_eq!(popped.use_last_block_cert_votes, expected_period == period);
    }
    assert!(queue.period_data_queue.is_empty());
    assert!(control.period_data_queue.is_empty());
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
