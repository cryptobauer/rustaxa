use super::*;
use ethereum_types::{H160, U256};
use std::sync::Arc;

fn entry(hash: u64, sender: H160, gas: u64) -> TransactionQueueEntry {
    TransactionQueueEntry {
        hash: H256::from_low_u64_be(hash),
        sender,
        nonce: U256::from(hash),
        gas_price: U256::from(10),
        gas,
        data_size: 3,
        rlp: vec![hash as u8, 1, 2],
        last_block_number: 0,
    }
}

fn request(owner: TransactionPackingOwner) -> TransactionPackingRequest {
    TransactionPackingRequest {
        owner,
        weight_limit: 1_000_000,
        min_transaction_gas: 21_000,
        proposal_period: 8,
        estimate_gas_limit: 21_000,
        last_block_number: 99,
        total_shards: 1,
        node_shard: 0,
        shard_period_interval: 1,
        candidates: vec![TransactionPackingCandidate {
            entry: entry(1, H160::from_low_u64_be(7), 100_000),
            cached_gas_used: None,
        }],
    }
}

#[test]
fn owner_mismatch_preserves_active_session_for_matching_abort() {
    let service = TransactionPackingService::new();
    let owner = TransactionPackingOwner::DagProposer(9);
    assert_eq!(
        service
            .prepare(request(owner))
            .unwrap()
            .request_estimates
            .len(),
        1
    );
    assert!(
        service
            .finalize(TransactionPackingOwner::DagProposer(777), Vec::new())
            .unwrap_err()
            .to_string()
            .contains("TM_RUNTIME_PACK_SESSION_OWNER_MISMATCH")
    );
    assert!(
        !service
            .abort(TransactionPackingOwner::DagProposer(8))
            .unwrap()
    );
    assert!(service.is_active().unwrap());
    assert!(service.abort(owner).unwrap());
    assert!(!service.is_active().unwrap());
}

#[test]
fn exact_estimate_count_and_hash_are_enforced_in_order() {
    let service = TransactionPackingService::new();
    let owner = TransactionPackingOwner::DagProposer(777);
    service.prepare(request(owner)).unwrap();
    assert!(
        service
            .finalize(owner, Vec::new())
            .unwrap_err()
            .to_string()
            .contains("expected 1 received 0")
    );
    assert!(
        service
            .finalize(
                owner,
                vec![TransactionPackingEstimate {
                    hash: H256::from_low_u64_be(2),
                    gas_used: 50_000,
                    last_block_number: 99,
                    result_rlp: vec![1],
                }],
            )
            .unwrap_err()
            .to_string()
            .contains("TM_RUNTIME_PACK_FINALIZE_HASH_MISMATCH")
    );
    assert!(service.abort(owner).unwrap());
}

#[test]
fn cached_and_declared_gas_avoid_external_estimation() {
    let service = TransactionPackingService::new();
    let mut input = request(TransactionPackingOwner::DagProposer(777));
    input.candidates = vec![
        TransactionPackingCandidate {
            entry: entry(1, H160::zero(), 21_000),
            cached_gas_used: None,
        },
        TransactionPackingCandidate {
            entry: entry(2, H160::zero(), 100_000),
            cached_gas_used: Some(30_000),
        },
    ];
    let step = service.prepare(input).unwrap();
    assert!(step.request_estimates.is_empty());
    assert_eq!(step.selected.len(), 2);
    assert!(!service.is_active().unwrap());
}

#[test]
fn external_result_returns_cache_and_demotion_intents() {
    let service = TransactionPackingService::new();
    let owner = TransactionPackingOwner::DagProposer(777);
    service.prepare(request(owner)).unwrap();
    let step = service
        .finalize(
            owner,
            vec![TransactionPackingEstimate {
                hash: H256::from_low_u64_be(1),
                gas_used: 20_000,
                last_block_number: 99,
                result_rlp: vec![7, 8],
            }],
        )
        .unwrap();
    assert!(matches!(
        step.effects.as_slice(),
        [
            TransactionPackingEffect::Demote(_),
            TransactionPackingEffect::CacheInsert(_)
        ]
    ));
    assert!(!step.stopped);
}

#[test]
fn finalize_requires_an_ordered_subset_of_prepare_demotions() {
    let service = TransactionPackingService::new();
    let owner = TransactionPackingOwner::DagProposer(7);
    let mut input = request(owner);
    for id in [2, 3, 4] {
        input.candidates.push(TransactionPackingCandidate {
            entry: entry(id, H160::from_low_u64_be(id), 100_000),
            cached_gas_used: Some(20_000),
        });
    }
    let prepared = service.prepare(input).unwrap();
    let hashes = [2, 3, 4].map(H256::from_low_u64_be);
    let expected = hashes.map(|hash| {
        TransactionPackingEffect::Demote(TransactionPackingDemotionIntent {
            hash,
            last_block_number: 99,
        })
    });
    assert_eq!(prepared.effects, expected);
    let error = service
        .acknowledge_demotions(owner, vec![hashes[2], hashes[0]])
        .unwrap_err();
    assert_eq!(error.to_string(), "TM_RUNTIME_PACK_DEMOTION_ACK_MISMATCH");
    let estimate = TransactionPackingEstimate {
        hash: H256::from_low_u64_be(1),
        gas_used: 30_000,
        last_block_number: 99,
        result_rlp: vec![0xc0],
    };
    let error = service.finalize(owner, vec![estimate.clone()]).unwrap_err();
    assert_eq!(error.to_string(), "TM_RUNTIME_PACK_DEMOTION_ACK_PENDING");
    service
        .acknowledge_demotions(owner, vec![hashes[0], hashes[2]])
        .unwrap();
    let finalized = service.finalize(owner, vec![estimate.clone()]).unwrap();
    assert_eq!(finalized.selected.len(), 1);
    assert_eq!(finalized.selected[0].hash, estimate.hash);
    assert!(!service.is_active().unwrap());
}

#[test]
fn shard_selection_uses_legacy_five_byte_sender_prefix() {
    let service = TransactionPackingService::new();
    let mut input = request(TransactionPackingOwner::DagProposer(777));
    input.total_shards = 2;
    input.node_shard = 1;
    input.proposal_period = 0;
    input.candidates[0].entry.sender =
        H160::from_slice(&[0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    assert_eq!(service.prepare(input).unwrap().request_estimates.len(), 1);
}

#[test]
fn request_and_selected_order_follow_candidate_snapshot() {
    let service = TransactionPackingService::new();
    let owner = TransactionPackingOwner::DagProposer(777);
    let mut input = request(owner);
    input.candidates = vec![
        TransactionPackingCandidate {
            entry: entry(1, H160::zero(), 100_000),
            cached_gas_used: None,
        },
        TransactionPackingCandidate {
            entry: entry(2, H160::zero(), 100_000),
            cached_gas_used: None,
        },
    ];
    let prepared = service.prepare(input).unwrap();
    assert_eq!(
        prepared
            .request_estimates
            .iter()
            .map(|request| request.entry.hash)
            .collect::<Vec<_>>(),
        vec![H256::from_low_u64_be(1), H256::from_low_u64_be(2)]
    );
    let finalized = service
        .finalize(
            owner,
            vec![
                TransactionPackingEstimate {
                    hash: H256::from_low_u64_be(1),
                    gas_used: 30_000,
                    last_block_number: 99,
                    result_rlp: vec![1],
                },
                TransactionPackingEstimate {
                    hash: H256::from_low_u64_be(2),
                    gas_used: 31_000,
                    last_block_number: 99,
                    result_rlp: vec![2],
                },
            ],
        )
        .unwrap();
    assert_eq!(
        finalized
            .selected
            .iter()
            .map(|selected| selected.hash)
            .collect::<Vec<_>>(),
        vec![H256::from_low_u64_be(1), H256::from_low_u64_be(2)]
    );
}

#[test]
fn active_session_rejects_sibling_owner() {
    let service = TransactionPackingService::new();
    service
        .prepare(request(TransactionPackingOwner::DagProposer(777)))
        .unwrap();
    assert!(
        service
            .prepare(request(TransactionPackingOwner::DagProposer(1)))
            .unwrap_err()
            .to_string()
            .contains("TM_RUNTIME_PACK_SESSION_ALREADY_ACTIVE")
    );
}

#[test]
fn poisoned_mutex_uses_stable_error_identifier() {
    let service = Arc::new(TransactionPackingService::new());
    let poisoner = Arc::clone(&service);
    assert!(
        std::thread::spawn(move || {
            let _guard = poisoner.session.lock().unwrap();
            panic!("poison packing mutex");
        })
        .join()
        .is_err()
    );
    assert_eq!(
        service.is_active().unwrap_err().to_string(),
        PACKING_LOCK_POISONED
    );
}
