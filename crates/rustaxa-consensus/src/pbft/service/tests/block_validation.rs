//! Checks candidate validation, wait conditions, and rejection facts.

use super::*;

#[test]
fn composed_block_validation_composes_dag_and_terminal_accept() -> Result<()> {
    use crate::pbft::manager::{
        PbftManagerBlockValidationAction as Action, PbftManagerBlockValidationStatus as Status,
    };

    let (path, storage) = temp_storage("rustaxa_consensus_composed_block_valid");
    let service = PbftService::restore(storage.clone(), config(1)).unwrap();
    let dag = dag_service(storage.clone());
    let final_chain = final_chain_with_pillar_voters_and_delay(storage.clone(), &[], 2);
    let genesis = H256::repeat_byte(1);
    let block_rlp = candidate_dag_block_rlp(genesis, 42);
    let block = dag_manager_block_from_rlp(&block_rlp)?;
    dag.lock_dag()?.state.add_block(block.clone())?;
    save_dag_block_to_storage(storage.as_ref(), block.hash, 1, 0, &block_rlp)?;
    let expected_order_hash = pbft_candidate_dag_order_hash(
        &dag.prepare_pbft_candidate_payload(1, block.hash)?
            .expect("payload should load")
            .payload,
    );

    let plan = service
        .validate_pbft_block_composed(
            &final_chain,
            &dag,
            composed_block_validation_candidate(
                composed_block_validation_fact(1, block.hash),
                H256::zero(),
                H256::zero(),
                expected_order_hash,
                u64::MAX,
                Vec::new(),
                None,
            ),
        )
        .unwrap();
    assert_eq!(plan.action, Action::Accept);
    assert_eq!(plan.status, Status::Accepted);

    drop(service);
    let _ = std::fs::remove_dir_all(path);
    Ok(())
}

#[test]
fn composed_block_validation_rejects_dag_missing_order() {
    use crate::pbft::manager::{
        PbftManagerBlockValidationAction as Action, PbftManagerBlockValidationStatus as Status,
    };

    let (path, storage) = temp_storage("rustaxa_consensus_composed_block_dag_missing");
    let service = PbftService::restore(storage.clone(), config(1)).unwrap();
    let dag = dag_service(storage.clone());
    let final_chain = final_chain_with_pillar_voters_and_delay(storage, &[], 2);

    let mut fact = composed_block_validation_fact(1, H256::repeat_byte(0x99));
    fact.pivot_is_null = true;
    fact.dag_order_required = false;
    let plan = service
        .validate_pbft_block_composed(
            &final_chain,
            &dag,
            composed_block_validation_candidate(
                fact,
                H256::zero(),
                H256::zero(),
                H256::zero(),
                u64::MAX,
                Vec::new(),
                None,
            ),
        )
        .unwrap();

    assert_eq!(plan.action, Action::Reject);
    assert_eq!(plan.status, Status::DagOrderMissing);

    drop(service);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn composed_block_validation_rejects_dag_order_hash_invalid() -> Result<()> {
    use crate::pbft::manager::{
        PbftManagerBlockValidationAction as Action, PbftManagerBlockValidationStatus as Status,
    };

    let (path, storage) = temp_storage("rustaxa_consensus_composed_block_dag_order_hash_invalid");
    let service = PbftService::restore(storage.clone(), config(1)).unwrap();
    let dag = dag_service(storage.clone());
    let final_chain = final_chain_with_pillar_voters_and_delay(storage.clone(), &[], 2);
    let genesis = H256::repeat_byte(1);
    let block_rlp = candidate_dag_block_rlp(genesis, 42);
    let block = dag_manager_block_from_rlp(&block_rlp)?;
    dag.lock_dag()?.state.add_block(block.clone())?;
    save_dag_block_to_storage(storage.as_ref(), block.hash, 1, 0, &block_rlp)?;
    let expected_hash = H256::repeat_byte(0xbb);

    let plan = service
        .validate_pbft_block_composed(
            &final_chain,
            &dag,
            composed_block_validation_candidate(
                composed_block_validation_fact(1, block.hash),
                H256::zero(),
                H256::zero(),
                expected_hash,
                u64::MAX,
                Vec::new(),
                None,
            ),
        )
        .unwrap();

    assert_eq!(plan.action, Action::Reject);
    assert_eq!(plan.status, Status::DagOrderInvalid);

    drop(service);
    let _ = std::fs::remove_dir_all(path);
    Ok(())
}

#[test]
fn composed_block_validation_rejects_dag_weight_exceeded() -> Result<()> {
    use crate::pbft::manager::{
        PbftManagerBlockValidationAction as Action, PbftManagerBlockValidationStatus as Status,
    };

    let (path, storage) = temp_storage("rustaxa_consensus_composed_block_dag_weight_invalid");
    let service = PbftService::restore(storage.clone(), config(1))?;
    let dag = dag_service(storage.clone());
    let genesis = H256::repeat_byte(1);
    let reward_block = H256::repeat_byte(0xa1);
    let reward_hashes = seed_reward_cert_votes(&service, reward_block, 1);
    service.apply_reward_votes_reset(RewardVoteResetApplyRequest {
        period: 1,
        round: 2,
        step: 3,
        block_hash: reward_block,
        sync: false,
    })?;

    dag.lock_dag()?.state.advance_empty_period(1)?;
    let first_rlp = candidate_dag_block_rlp(genesis, 42);
    let first = dag_manager_block_from_rlp(&first_rlp)?;
    dag.lock_dag()?.state.add_block(first.clone())?;
    save_dag_block_to_storage(storage.as_ref(), first.hash, 1, 0, &first_rlp)?;
    let second_rlp = candidate_dag_block_rlp(genesis, 43);
    let second = dag_manager_block_from_rlp(&second_rlp)?;
    dag.lock_dag()?.state.add_block(second.clone())?;
    save_dag_block_to_storage(storage.as_ref(), second.hash, 1, 0, &second_rlp)?;

    let ghost = dag.dag_ghost_path(crate::dag_transaction_service::DagGhostPathRoot::Block(
        genesis,
    ))?;
    let divergent = if ghost[1] == first.hash {
        second.hash
    } else {
        first.hash
    };
    let prepared = dag
        .prepare_pbft_candidate_payload(2, divergent)?
        .expect("divergent candidate payload");
    let order_hash = pbft_candidate_dag_order_hash(&prepared.payload);

    let (previous_rlp, previous) = pbft_block_rlp_with_pivot(H256::zero(), genesis, 1);
    storage
        .period()
        .write(1, &period_data_with_pbft_block(&previous_rlp))?;
    storage.period().write_pbft_period(previous.block_hash, 1)?;
    service.pbft_chain_update(previous.block_hash, genesis)?;

    let plan = service.validate_pbft_block_composed(
        &final_chain_with_pillar_voters_and_delay(storage.clone(), &[], 2),
        &dag,
        composed_block_validation_candidate(
            composed_block_validation_fact(2, divergent),
            previous.block_hash,
            H256::zero(),
            order_hash,
            41,
            reward_hashes,
            None,
        ),
    )?;
    assert_eq!(plan.action, Action::Reject);
    assert_eq!(plan.status, Status::DagWeightInvalid);
    assert!(
        !service
            .manager_state()
            .state
            .has_cached_anchor_dag_order(divergent)
    );

    drop(dag);
    drop(service);
    let _ = std::fs::remove_dir_all(path);
    Ok(())
}

#[test]
fn composed_block_validation_rejects_invalid_pbft_chain() {
    use crate::pbft::manager::{
        PbftManagerBlockValidationAction as Action, PbftManagerBlockValidationStatus as Status,
    };

    let (path, storage) = temp_storage("rustaxa_consensus_composed_block_chain_invalid");
    let service = PbftService::restore(storage.clone(), config(1)).unwrap();
    let final_chain = final_chain_with_pillar_voters_and_delay(storage.clone(), &[], 2);
    let mut fact = composed_block_validation_fact(1, H256::repeat_byte(0x32));
    fact.pbft_chain_status = crate::pbft::manager::PbftManagerBlockValidationFactStatus::Valid;
    fact.final_chain_hash_status =
        crate::pbft::manager::PbftManagerBlockValidationFactStatus::Valid;
    fact.reward_votes_status = crate::pbft::manager::PbftManagerBlockValidationFactStatus::Valid;
    let plan = service
        .validate_pbft_block_composed(
            &final_chain,
            &dag_service(storage.clone()),
            composed_block_validation_candidate(
                fact,
                H256::repeat_byte(0x41),
                H256::zero(),
                H256::zero(),
                u64::MAX,
                Vec::new(),
                None,
            ),
        )
        .unwrap();

    assert_eq!(plan.action, Action::Reject);
    assert_eq!(plan.status, Status::PbftChainInvalid);
    drop(service);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn composed_block_validation_rejects_invalid_final_chain_hash() {
    use crate::pbft::manager::{
        PbftManagerBlockValidationAction as Action, PbftManagerBlockValidationStatus as Status,
    };

    let (path, storage) = temp_storage("rustaxa_consensus_composed_block_final_chain_invalid");
    let service = PbftService::restore(storage.clone(), config(1)).unwrap();
    let final_chain = final_chain_with_pillar_voters_and_delay(storage.clone(), &[], 2);
    let plan = service
        .validate_pbft_block_composed(
            &final_chain,
            &dag_service(storage.clone()),
            composed_block_validation_candidate(
                composed_block_validation_fact(1, H256::repeat_byte(0x32)),
                H256::zero(),
                H256::repeat_byte(0x42),
                H256::zero(),
                u64::MAX,
                Vec::new(),
                None,
            ),
        )
        .unwrap();

    assert_eq!(plan.action, Action::Reject);
    assert_eq!(plan.status, Status::FinalChainHashInvalid);
    drop(service);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn composed_block_validation_rejects_invalid_reward_votes() {
    use crate::pbft::manager::{
        PbftManagerBlockValidationAction as Action, PbftManagerBlockValidationStatus as Status,
    };

    let (path, storage) = temp_storage("rustaxa_consensus_composed_block_reward_invalid");
    let service = PbftService::restore(storage.clone(), config(1)).unwrap();
    let previous = H256::repeat_byte(0x43);
    service.pbft_chain_update(previous, H256::zero()).unwrap();
    let final_chain = final_chain_with_pillar_voters_and_delay(storage.clone(), &[], 2);
    let plan = service
        .validate_pbft_block_composed(
            &final_chain,
            &dag_service(storage.clone()),
            composed_block_validation_candidate(
                composed_block_validation_fact(2, H256::repeat_byte(0x32)),
                previous,
                H256::zero(),
                H256::zero(),
                u64::MAX,
                vec![H256::repeat_byte(0x44)],
                None,
            ),
        )
        .unwrap();

    assert_eq!(plan.action, Action::Reject);
    assert_eq!(plan.status, Status::RewardVotesInvalid);
    drop(service);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn composed_block_validation_rejects_missing_pillar_anchor() {
    use crate::pbft::manager::{
        PbftManagerBlockValidationAction as Action,
        PbftManagerBlockValidationFactStatus as FactStatus,
        PbftManagerBlockValidationStatus as Status,
    };

    let (path, storage) = temp_storage("rustaxa_consensus_composed_block_pillar_invalid");
    let service = PbftService::restore(storage.clone(), config(1)).unwrap();
    service.complete_pillar_bootstrap().unwrap();
    let final_chain = final_chain_with_pillar_voters_and_delay(storage.clone(), &[], 2);
    let mut fact = composed_block_validation_fact(1, H256::repeat_byte(0x32));
    fact.extra_data_required = true;
    fact.extra_data_present = true;
    fact.extra_data_pillar_hash_present = true;
    fact.pillar_block_required = true;
    fact.pillar_block_status = FactStatus::NotChecked;
    let plan = service
        .validate_pbft_block_composed(
            &final_chain,
            &dag_service(storage.clone()),
            composed_block_validation_candidate(
                fact,
                H256::zero(),
                H256::zero(),
                H256::zero(),
                u64::MAX,
                Vec::new(),
                Some(H256::repeat_byte(0x45)),
            ),
        )
        .unwrap();

    assert_eq!(plan.action, Action::Reject);
    assert_eq!(plan.status, Status::PillarBlockInvalid);
    drop(service);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn composed_block_validation_returns_final_chain_wait_without_looping() {
    use crate::pbft::manager::{
        PbftManagerBlockValidationAction as Action,
        PbftManagerBlockValidationNextCheck as NextCheck,
        PbftManagerBlockValidationStatus as Status,
    };

    let (path, storage) = temp_storage("rustaxa_consensus_composed_block_final_chain_wait");
    let service = PbftService::restore(storage.clone(), config(1)).unwrap();
    let final_chain = final_chain_with_pillar_voters(storage.clone(), &[]);
    let plan = service
        .validate_pbft_block_composed(
            &final_chain,
            &dag_service(storage.clone()),
            composed_block_validation_candidate(
                composed_block_validation_fact(1, H256::repeat_byte(0x32)),
                H256::zero(),
                H256::zero(),
                H256::zero(),
                u64::MAX,
                Vec::new(),
                None,
            ),
        )
        .unwrap();

    assert_eq!(plan.action, Action::WaitForFinalization);
    assert_eq!(plan.status, Status::FinalChainHashMissing);
    assert_eq!(plan.next_check, NextCheck::ValidateFinalChainHash);
    drop(service);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn composed_block_validation_propagates_pillar_readiness_error() {
    use crate::pbft::manager::PbftManagerBlockValidationFactStatus as FactStatus;

    let (path, storage) = temp_storage("rustaxa_consensus_composed_block_pillar_error");
    let service = PbftService::restore(storage.clone(), config(1)).unwrap();
    let final_chain = final_chain_with_pillar_voters_and_delay(storage.clone(), &[], 2);
    let mut fact = composed_block_validation_fact(1, H256::repeat_byte(0x32));
    fact.extra_data_required = true;
    fact.extra_data_present = true;
    fact.extra_data_pillar_hash_present = true;
    fact.pillar_block_required = true;
    fact.pillar_block_status = FactStatus::NotChecked;
    let error = service
        .validate_pbft_block_composed(
            &final_chain,
            &dag_service(storage.clone()),
            composed_block_validation_candidate(
                fact,
                H256::zero(),
                H256::zero(),
                H256::zero(),
                u64::MAX,
                Vec::new(),
                Some(H256::repeat_byte(0x46)),
            ),
        )
        .expect_err("pillar readiness failures propagate");

    assert!(
        error
            .to_string()
            .contains("PBFT_SERVICE_PILLAR_UNAVAILABLE"),
        "unexpected pillar readiness error: {error:#}"
    );
    drop(service);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn retained_certificate_waits_for_its_missing_dag_order() -> Result<()> {
    let (_path, storage) = temp_storage("rustaxa_consensus_certified_dag_recovery");
    let service = PbftService::restore(storage.clone(), config(1))?;
    let dag = dag_service(storage.clone());
    let final_chain = final_chain_with_pillar_voters_and_delay(storage.clone(), &[], 2);
    let dag_rlp = candidate_dag_block_rlp(H256::repeat_byte(1), 42);
    let dag_block = dag_manager_block_from_rlp(&dag_rlp)?;
    let mut order = RlpStream::new_list(1);
    order.begin_list(1).append(&dag_block.hash);
    let mut hash = [0; 32];
    let mut hasher = tiny_keccak::Keccak::v256();
    tiny_keccak::Hasher::update(&mut hasher, &order.out());
    tiny_keccak::Hasher::finalize(hasher, &mut hash);
    let hash = H256(hash);
    let (block_rlp, block) = proposed_admission_block_rlp(1, dag_block.hash, hash);
    assert!(service.publish_proposed_block_effect(block_rlp.clone())?);

    assert!(!service.qualify_retained_certified_proposal(
        &final_chain,
        &dag,
        1,
        block.block_hash,
        &block_rlp,
    )?);

    dag.lock_dag()?.state.add_block(dag_block.clone())?;
    save_dag_block_to_storage(storage.as_ref(), dag_block.hash, 1, 0, &dag_rlp)?;
    assert!(service.qualify_retained_certified_proposal(
        &final_chain,
        &dag,
        1,
        block.block_hash,
        &block_rlp,
    )?);
    Ok(())
}

#[test]
fn retained_certificate_waits_for_missing_reward_vote_payloads() -> Result<()> {
    let (_path, storage) = temp_storage("rustaxa_consensus_certified_missing_reward_votes");
    let service = PbftService::restore(storage.clone(), config(1))?;
    service.pbft_chain_update(H256::zero(), H256::zero())?;
    let dag = dag_service(storage.clone());
    let final_chain = final_chain_with_pillar_voters_and_delay(storage, &[], 2);
    let (block_rlp, block) = proposed_admission_block_rlp(2, H256::zero(), H256::zero());
    assert!(service.publish_proposed_block_effect(block_rlp.clone())?);
    assert!(!service.qualify_retained_certified_proposal(
        &final_chain,
        &dag,
        2,
        block.block_hash,
        &block_rlp,
    )?);
    Ok(())
}
