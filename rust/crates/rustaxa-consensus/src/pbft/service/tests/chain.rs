//! Checks shared PBFT chain lookup, validation, and publication.

use super::*;

#[test]
fn pbft_chain_task_methods_preserve_chain_semantics() {
    let (path, storage) = temp_storage("rustaxa_consensus_pbft_service_chain_task_wrapper");
    let service = PbftService::restore(storage, config(1)).unwrap();

    let initial = service.pbft_chain_head();
    assert_eq!(initial.size, 0);
    assert_eq!(initial.non_empty_size, 0);
    assert_eq!(initial.last_pbft_block_hash, H256::zero());
    assert_eq!(initial.last_non_null_pbft_dag_anchor_hash, H256::zero());

    assert!(matches!(
        service.pbft_chain_validate_block(1, H256::zero()),
        PbftBlockValidation::Valid
    ));

    assert!(
        !service
            .pbft_chain_block_exists(H256::from_low_u64_be(7))
            .unwrap()
    );
    let chain_update = service
        .pbft_chain_update(H256::from_low_u64_be(11), H256::zero())
        .unwrap();
    assert_eq!(chain_update.size, 1);
    assert_eq!(chain_update.last_pbft_block_hash, H256::from_low_u64_be(11));

    assert_eq!(
        service.pbft_chain_head(),
        PbftChainHead {
            head_hash: H256::zero(),
            size: 1,
            non_empty_size: 0,
            last_pbft_block_hash: H256::from_low_u64_be(11),
            last_non_null_pbft_dag_anchor_hash: H256::zero(),
        }
    );
    assert!(matches!(
        service.pbft_chain_validate_block(2, H256::from_low_u64_be(11)),
        PbftBlockValidation::Valid
    ));
    assert!(matches!(
        service.pbft_chain_validate_block(3, H256::from_low_u64_be(11)),
        PbftBlockValidation::PeriodMismatch {
            expected: 2,
            actual: 3
        }
    ));

    drop(service);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn manager_and_public_chain_share_one_native_owner() {
    let (path, storage) = temp_storage("rustaxa_consensus_pbft_service_shared_chain");
    let service = PbftService::restore(storage, config(1)).unwrap();

    service
        .chain()
        .update(
            ethereum_types::H256::from([7; 32]),
            ethereum_types::H256::from([4; 32]),
        )
        .unwrap();
    let public_head = service.chain().head();
    let manager_head = service
        .manager_state()
        .chain
        .read()
        .expect("PBFT chain lock should remain healthy")
        .state
        .head();
    assert_eq!(public_head, manager_head);

    drop(service);
    let _ = std::fs::remove_dir_all(path);
}
