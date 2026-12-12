//! Checks head recovery and retention of the last non-null DAG anchor.

use super::*;
use rlp::RlpStream;
use rustaxa_storage::{Config, Storage};
use std::sync::Arc;

fn hash(v: u64) -> H256 {
    H256::from_low_u64_be(v)
}

fn head(size: u64, non_empty_size: u64, last: u64, last_non_null: u64) -> PbftChainHead {
    PbftChainHead {
        head_hash: H256::zero(),
        size,
        non_empty_size,
        last_pbft_block_hash: hash(last),
        last_non_null_pbft_dag_anchor_hash: hash(last_non_null),
    }
}

fn temp_storage(name: &str) -> Storage {
    let path = crate::test_paths::new_path(name);
    Storage::new(Config::new(path)).unwrap()
}

fn pbft_block_rlp(prev: H256, pivot: H256, period: u64) -> Vec<u8> {
    let mut stream = RlpStream::new_list(8);
    stream.append(&prev);
    stream.append(&pivot);
    stream.begin_list(0);
    stream.begin_list(0);
    stream.append(&period);
    stream.append(&0u64);
    stream.append(&0u64);
    stream.append(&Vec::<u8>::new());
    stream.out().to_vec()
}

fn period_data_rlp(block_rlp: &[u8]) -> Vec<u8> {
    let mut stream = RlpStream::new_list(4);
    stream.append_raw(block_rlp, 1);
    stream.begin_list(0);
    stream.begin_list(0);
    stream.begin_list(0);
    stream.out().to_vec()
}

#[test]
fn rejects_invalid_head_invariant() {
    let err = PbftChain::new(head(2, 3, 0, 0)).unwrap_err().to_string();
    assert!(err.contains("non_empty_size"));
}

#[test]
fn projects_and_updates_non_null_anchor_block() {
    let mut chain = PbftChain::new(head(1, 0, 11, 0)).unwrap();

    let projected = chain.project_update(hash(12), hash(99)).unwrap();
    assert_eq!(projected.size, 2);
    assert_eq!(projected.non_empty_size, 1);
    assert_eq!(projected.last_pbft_block_hash, hash(12));
    assert_eq!(projected.last_non_null_pbft_dag_anchor_hash, hash(99));

    let updated = chain.update(hash(12), hash(99)).unwrap();
    assert_eq!(updated, projected);
    assert_eq!(chain.head(), projected);
}

#[test]
fn updates_null_anchor_without_changing_non_empty_or_last_non_null_anchor() {
    let mut chain = PbftChain::new(head(4, 2, 44, 777)).unwrap();

    let updated = chain.update(hash(45), H256::zero()).unwrap();
    assert_eq!(updated.size, 5);
    assert_eq!(updated.non_empty_size, 2);
    assert_eq!(updated.last_pbft_block_hash, hash(45));
    assert_eq!(updated.last_non_null_pbft_dag_anchor_hash, hash(777));
}

#[test]
fn projects_legacy_json_head_from_anchor_classification() {
    let chain = PbftChain::new(head(4, 2, 44, 777)).unwrap();

    let non_empty = chain.project_legacy_json_head(hash(45), true).unwrap();
    assert_eq!(non_empty.size, 5);
    assert_eq!(non_empty.non_empty_size, 3);
    assert_eq!(non_empty.last_pbft_block_hash, hash(45));
    assert_eq!(non_empty.last_non_null_pbft_dag_anchor_hash, hash(777));

    let empty = chain.project_legacy_json_head(hash(46), false).unwrap();
    assert_eq!(empty.size, 5);
    assert_eq!(empty.non_empty_size, 2);
    assert_eq!(empty.last_pbft_block_hash, hash(46));
    assert_eq!(empty.last_non_null_pbft_dag_anchor_hash, hash(777));
}

#[test]
fn validates_next_block_period_and_previous_hash() {
    let chain = PbftChain::new(head(3, 2, 333, 222)).unwrap();

    assert_eq!(
        chain.validate_next_block(4, hash(333)),
        PbftBlockValidation::Valid
    );
    assert_eq!(
        chain.validate_next_block(5, hash(333)),
        PbftBlockValidation::PeriodMismatch {
            expected: 4,
            actual: 5
        }
    );
    assert_eq!(
        chain.validate_next_block(4, hash(999)),
        PbftBlockValidation::PreviousHashMismatch {
            expected: hash(333),
            actual: hash(999)
        }
    );
}

#[test]
fn storage_restore_initializes_default_head_when_missing() {
    let storage = temp_storage("rustaxa_consensus_pbft_chain_restore_default");

    let restored = restore_pbft_chain_from_storage(&storage).unwrap();

    assert!(restored.initialized_default);
    assert_eq!(restored.head, default_head());
    assert!(storage.pbft().head(H256::zero()).unwrap().is_some());
}

#[test]
fn storage_restore_parses_legacy_head_and_recovers_last_anchor() {
    let storage = temp_storage("rustaxa_consensus_pbft_chain_restore_anchor");
    let first = pbft_block_rlp(H256::zero(), hash(100), 1);
    let first_hash = PbftBlockLink::try_from(SignedPbftBlockRlp::new(&first))
        .unwrap()
        .block_hash;
    let second = pbft_block_rlp(first_hash, H256::zero(), 2);
    let second_hash = PbftBlockLink::try_from(SignedPbftBlockRlp::new(&second))
        .unwrap()
        .block_hash;
    storage.period().write(1, &period_data_rlp(&first)).unwrap();
    storage.period().write_pbft_period(first_hash, 1).unwrap();
    storage
        .period()
        .write(2, &period_data_rlp(&second))
        .unwrap();
    storage.period().write_pbft_period(second_hash, 2).unwrap();
    let legacy_head = format!(
        r#"{{"head_hash":"{}","size":2,"non_empty_size":1,"last_pbft_block_hash":"{}"}}"#,
        format_hash(H256::zero()),
        format_hash(second_hash)
    );
    storage
        .pbft()
        .write_head(H256::zero(), legacy_head.as_bytes())
        .unwrap();

    let restored = restore_pbft_chain_from_storage(&storage).unwrap();

    assert!(!restored.initialized_default);
    assert_eq!(restored.head.size, 2);
    assert_eq!(restored.head.non_empty_size, 1);
    assert_eq!(restored.head.last_pbft_block_hash, second_hash);
    assert_eq!(restored.head.last_non_null_pbft_dag_anchor_hash, hash(100));
}

#[test]
fn storage_loads_pbft_block_by_hash_from_period_data() {
    let storage = temp_storage("rustaxa_consensus_pbft_chain_load_block");
    let block = pbft_block_rlp(H256::zero(), hash(9), 1);
    let block_hash = PbftBlockLink::try_from(SignedPbftBlockRlp::new(&block))
        .unwrap()
        .block_hash;
    storage.period().write(1, &period_data_rlp(&block)).unwrap();
    storage.period().write_pbft_period(block_hash, 1).unwrap();

    let loaded = load_pbft_block_from_storage(&storage, block_hash).unwrap();
    let missing = load_pbft_block_from_storage(&storage, hash(999)).unwrap();

    assert!(loaded.found);
    assert_eq!(loaded.block_rlp, block);
    assert!(!missing.found);
    assert!(missing.block_rlp.is_empty());
}

#[test]
fn service_owns_restore_lock_transitions_and_storage_lifetime_without_cxx() {
    let storage = Arc::new(temp_storage("rustaxa_consensus_pbft_chain_service"));
    let block = pbft_block_rlp(H256::zero(), hash(9), 1);
    let block_hash = PbftBlockLink::try_from(SignedPbftBlockRlp::new(&block))
        .unwrap()
        .block_hash;
    storage.period().write(1, &period_data_rlp(&block)).unwrap();
    storage.period().write_pbft_period(block_hash, 1).unwrap();

    let service = PbftChainService::restore(storage.clone()).unwrap();
    drop(storage);

    assert!(service.initialized_default());
    assert_eq!(service.head().size, 0);
    assert!(service.block_exists(block_hash).unwrap());
    assert_eq!(service.block_rlp(block_hash).unwrap().block_rlp, block);
    assert_eq!(
        service.validate_block(1, H256::zero()),
        PbftBlockValidation::Valid
    );

    assert_eq!(service.head().size, 0);
    let updated = service.update(block_hash, hash(9)).unwrap();
    assert_eq!(updated.size, 1);
    assert_eq!(updated.non_empty_size, 1);
    assert_eq!(service.head(), updated);
}

#[test]
fn fallible_validation_reports_poisoned_chain_lock() {
    let service = PbftChainService::from_parts(None, default_head(), false).unwrap();
    let state = service.state.clone();
    let poison = std::thread::spawn(move || {
        let _guard = state.write().unwrap();
        panic!("poison PBFT chain lock");
    });
    assert!(poison.join().is_err());

    let error = service
        .try_validate_block(1, H256::zero())
        .expect_err("poison must be returned to native pipelines");
    assert_eq!(error.to_string(), "PBFT_CHAIN_SERVICE_LOCK_POISONED");
}
