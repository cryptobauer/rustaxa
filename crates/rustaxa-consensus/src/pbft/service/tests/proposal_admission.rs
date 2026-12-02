//! Checks exact proposed block input, validation, and cache updates.

use super::*;

#[test]
fn proposed_block_effect_derives_identity_and_preserves_duplicate_semantics() {
    let (path, storage) = temp_storage("rustaxa_pbft_proposed_effect");
    let service = PbftService::restore(storage.clone(), config(10)).unwrap();
    service.enable_validator_vote_metrics();
    let (block_rlp, link) = pbft_block_rlp(2, 7);

    assert!(
        service
            .publish_proposed_block_effect(block_rlp.clone())
            .unwrap()
    );
    let published = service
        .proposed_block(link.period, link.block_hash)
        .expect("derived proposal identity is indexed");
    assert_eq!(published.pivot_hash, link.pivot_dag_block_hash);
    assert_eq!(published.block_rlp, block_rlp);
    assert!(
        !service
            .publish_proposed_block_effect(published.block_rlp.clone())
            .unwrap()
    );
    assert!(service.publish_proposed_block_effect(vec![0x01]).is_err());
    assert_eq!(service.proposed_blocks().snapshot_entries().len(), 1);
    assert_eq!(service.validator_participation().pbft_blocks_proposed, 0);

    let (local_rlp, _) = pbft_block_rlp(3, 7);
    service
        .publish_local_proposed_block_effect(local_rlp.clone())
        .unwrap();
    service
        .publish_local_proposed_block_effect(local_rlp)
        .unwrap();
    assert!(
        service
            .publish_local_proposed_block_effect(vec![0x01])
            .is_err()
    );
    assert_eq!(service.validator_participation().pbft_blocks_proposed, 1);

    let restored = PbftService::restore(storage, config(10)).unwrap();
    restored.enable_validator_vote_metrics();
    assert_eq!(restored.validator_participation().pbft_blocks_proposed, 0);
    assert!(
        restored
            .proposed_block(link.period, link.block_hash)
            .is_some()
    );

    drop(restored);
    drop(service);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn proposed_block_admission_returns_typed_missing_result() {
    let (path, storage) = temp_storage("rustaxa_pbft_proposed_admission_missing");
    let service = PbftService::restore(storage.clone(), config(10)).unwrap();
    let final_chain = final_chain_with_pillar_voters(storage.clone(), &[]);
    let dag = dag_service(storage);

    let result = service
        .admit_proposed_block(
            &final_chain,
            &dag,
            PbftProposedBlockAdmissionRequest {
                period: 2,
                block_hash: H256::repeat_byte(2),
                pbft_gas_limit: 1_000_000,
                extra_data_required: false,
                pillar_block_required: false,
            },
        )
        .unwrap();

    assert_eq!(result.status, PbftProposedBlockAdmissionStatus::Missing);
    assert!(result.block_rlp.is_empty());
    drop(final_chain);
    drop(service);
    drop(dag);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn proposed_block_admission_returns_cached_canonical_block_without_revalidation() {
    let (path, storage) = temp_storage("rustaxa_pbft_proposed_admission_cached");
    let service = PbftService::restore(storage.clone(), config(10)).unwrap();
    let final_chain = final_chain_with_pillar_voters(storage.clone(), &[]);
    let dag = dag_service(storage);
    let (block_rlp, link) = proposed_admission_block_rlp(2, H256::zero(), H256::zero());
    service
        .publish_proposed_block(
            link.period,
            link.block_hash,
            link.pivot_dag_block_hash,
            block_rlp.clone(),
        )
        .unwrap();
    service
        .mark_proposed_block_valid(link.period, link.block_hash)
        .unwrap();

    let result = service
        .admit_proposed_block(
            &final_chain,
            &dag,
            PbftProposedBlockAdmissionRequest {
                period: link.period,
                block_hash: link.block_hash,
                pbft_gas_limit: 1_000_000,
                extra_data_required: false,
                pillar_block_required: false,
            },
        )
        .unwrap();

    assert_eq!(
        result.status,
        PbftProposedBlockAdmissionStatus::AcceptedAlreadyValid
    );
    assert_eq!(result.block_rlp, block_rlp);
    drop(final_chain);
    drop(service);
    drop(dag);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn proposed_block_admission_rejects_malformed_timestamp_and_signature_without_cache_mutation() {
    let (path, storage) = temp_storage("rustaxa_pbft_proposed_admission_malformed");
    let service = PbftService::restore(storage.clone(), config(10)).unwrap();
    let final_chain = final_chain_with_pillar_voters(storage.clone(), &[]);
    let dag = dag_service(storage);

    for (period, invalid_timestamp, valid_signature) in [(2, true, true), (3, false, false)] {
        let (block_rlp, link) = proposed_admission_block_rlp_with_shape(
            period,
            H256::zero(),
            H256::zero(),
            invalid_timestamp,
            valid_signature,
        );
        service
            .publish_proposed_block(
                link.period,
                link.block_hash,
                link.pivot_dag_block_hash,
                block_rlp,
            )
            .unwrap();
        let result = service.admit_proposed_block(
            &final_chain,
            &dag,
            PbftProposedBlockAdmissionRequest {
                period: link.period,
                block_hash: link.block_hash,
                pbft_gas_limit: 1_000_000,
                extra_data_required: false,
                pillar_block_required: false,
            },
        );
        assert!(result.is_err());
        assert!(
            !service
                .proposed_block(link.period, link.block_hash)
                .expect("malformed proposal remains indexed but invalid")
                .is_valid
        );
    }

    drop(final_chain);
    drop(service);
    drop(dag);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn proposed_block_extra_data_accepts_non_utf8_implementation_bytes() {
    let mut extra = RlpStream::new_list(6);
    extra.append(&1_u16);
    extra.append(&2_u16);
    extra.append(&3_u16);
    extra.append(&4_u16);
    extra.append(&vec![0xff_u8, 0xfe]);
    extra.append_empty_data();
    let mut block = RlpStream::new_list(9);
    block.append(&H256::zero());
    block.append(&H256::zero());
    block.append(&H256::zero());
    block.append(&H256::zero());
    block.append(&1_u64);
    block.append(&0_u64);
    block.begin_list(0);
    block.append(&extra.out().to_vec());
    block.append(&vec![0_u8; 65]);
    let block = block.out().to_vec();

    assert_eq!(
        decode_pbft_proposed_block_extra_data(&Rlp::new(&block)).unwrap(),
        (true, None)
    );
}

#[test]
fn proposed_block_admission_composes_validation_and_marks_cache_valid() -> Result<()> {
    let (path, storage) = temp_storage("rustaxa_consensus_proposed_block_admission_valid");
    let service = PbftService::restore(storage.clone(), config(1))?;
    let dag = dag_service(storage.clone());
    let final_chain = final_chain_with_pillar_voters_and_delay(storage.clone(), &[], 2);
    let genesis = H256::repeat_byte(1);
    let dag_block_rlp = candidate_dag_block_rlp(genesis, 42);
    let dag_block = dag_manager_block_from_rlp(&dag_block_rlp)?;
    dag.lock_dag()?.state.add_block(dag_block.clone())?;
    save_dag_block_to_storage(storage.as_ref(), dag_block.hash, 1, 0, &dag_block_rlp)?;
    let order_hash = pbft_candidate_dag_order_hash(
        &dag.prepare_pbft_candidate_payload(1, dag_block.hash)?
            .expect("payload should load")
            .payload,
    );
    let (block_rlp, link) = proposed_admission_block_rlp(1, dag_block.hash, order_hash);
    service.publish_proposed_block(
        link.period,
        link.block_hash,
        link.pivot_dag_block_hash,
        block_rlp.clone(),
    )?;

    let result = service.admit_proposed_block(
        &final_chain,
        &dag,
        PbftProposedBlockAdmissionRequest {
            period: link.period,
            block_hash: link.block_hash,
            pbft_gas_limit: u64::MAX,
            extra_data_required: false,
            pillar_block_required: false,
        },
    )?;

    assert_eq!(
        result.status,
        PbftProposedBlockAdmissionStatus::AcceptedNewlyValidated
    );
    assert_eq!(result.block_rlp, block_rlp);
    assert!(
        service
            .proposed_block(link.period, link.block_hash)
            .expect("proposal remains indexed")
            .is_valid
    );

    drop(final_chain);
    drop(service);
    drop(dag);
    let _ = std::fs::remove_dir_all(path);
    Ok(())
}

#[test]
fn pbft_service_proposed_block_task_methods_preserve_semantics() {
    let (path, storage) =
        temp_storage("rustaxa_consensus_pbft_service_proposed_block_task_wrapper");
    let service = PbftService::restore(storage.clone(), config(1)).unwrap();

    let (rlp, link) = pbft_block_rlp(13, 12_345);
    assert!(
        service
            .publish_proposed_block(
                link.period,
                link.block_hash,
                link.pivot_dag_block_hash,
                rlp.clone()
            )
            .unwrap()
    );
    assert_eq!(storage.pbft().proposed_rlp().unwrap().len(), 1);
    let first = service
        .proposed_block(link.period, link.block_hash)
        .expect("proposal should be published");
    assert_eq!(first.block_hash, link.block_hash);
    assert_eq!(first.pivot_hash, link.pivot_dag_block_hash);
    assert!(!first.is_valid);

    service
        .mark_proposed_block_valid(link.period, link.block_hash)
        .unwrap();
    let marked = service
        .proposed_block(link.period, link.block_hash)
        .expect("proposal should still exist after mark");
    assert!(marked.is_valid);
    assert_eq!(service.proposed_blocks().snapshot_entries().len(), 1);
    assert!(service.proposed_blocks().snapshot_entries()[0].is_valid);
    assert!(
        service
            .proposed_block(link.period, H256::from_low_u64_be(99))
            .is_none()
    );

    assert!(
        !service
            .publish_proposed_block(link.period, link.block_hash, link.pivot_dag_block_hash, rlp)
            .unwrap()
    );
    assert_eq!(storage.pbft().proposed_rlp().unwrap().len(), 1);

    drop(service);
    let _ = std::fs::remove_dir_all(path);
}
