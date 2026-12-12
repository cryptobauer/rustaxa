//! Exercises selection through the service for empty, valid and rejected candidate sets.

use super::*;

#[test]
fn select_leader_composed_no_candidate() {
    let (service, storage) = test_service("select_composed_no_candidate");
    let final_chain = test_final_chain(&storage);
    let dag_transaction_service = test_dag_transaction_service(&storage);

    let result = service
        .select_leader_composed(
            &final_chain,
            &dag_transaction_service,
            PbftComposedLeaderSelectionRequest {
                period: 12,
                round: 2,
                pbft_gas_limit: 1_000_000,
                extra_data_required: false,
                pillar_block_required: false,
            },
        )
        .unwrap();
    assert_eq!(result.status, PbftLeaderSelectionStatus::NoCandidates);
    assert!(!result.selected);
}

#[test]
fn select_leader_composed_selected() {
    let (service, storage) = test_service("select_composed_selected");
    let final_chain = test_final_chain(&storage);
    let dag_transaction_service = test_dag_transaction_service(&storage);
    let selected_period = 1;
    let dag_block_rlp = dag_block_with_payload(H256::repeat_byte(1), 1, &[], 0);
    let dag_block = dag_manager_block_from_rlp(&dag_block_rlp).unwrap();
    dag_transaction_service
        .lock_dag()
        .unwrap()
        .state
        .add_block(dag_manager_block_from_rlp(&dag_block_rlp).unwrap())
        .unwrap();
    let dag_block_hash = dag_block.hash;
    save_dag_block_to_storage(storage.as_ref(), dag_block_hash, 1, 0, &dag_block_rlp).unwrap();
    let prepared = dag_transaction_service
        .prepare_pbft_candidate_payload(selected_period, dag_block_hash)
        .unwrap()
        .expect("dag candidate payload");
    let order_hash = test_dag_order_hash(&prepared.payload);

    let (block_rlp, link) = composed_signed_pbft_block_with_parts(
        selected_period,
        dag_block_hash,
        order_hash,
        H256::zero(),
    );
    let block_hash: [u8; 32] = link.block_hash.into();
    let pivot_hash: [u8; 32] = link.pivot_dag_block_hash.into();
    let vote_hash =
        insert_proposal_vote_with_period(&service, block_hash, NODE_SECRET, 4, selected_period);
    insert_proposed_block_with_period(
        &service,
        selected_period,
        block_hash,
        pivot_hash,
        block_rlp.clone(),
    );

    let entry = service
        .proposed_blocks()
        .read()
        .unwrap()
        .get(selected_period, link.block_hash)
        .unwrap()
        .clone();
    let candidate = pbft_service::proposed_block_validation_candidate(
        &entry,
        PbftProposedBlockAdmissionRequest {
            period: selected_period,
            block_hash: link.block_hash,
            pbft_gas_limit: 1_000_000,
            extra_data_required: false,
            pillar_block_required: false,
        },
    )
    .unwrap();
    let validation = service
        .validate_pbft_block_composed(&final_chain, &dag_transaction_service, candidate)
        .unwrap();
    assert_eq!(
        validation.action,
        PbftManagerBlockValidationAction::Accept,
        "{validation:?}"
    );

    let result = service
        .select_leader_composed(
            &final_chain,
            &dag_transaction_service,
            PbftComposedLeaderSelectionRequest {
                period: selected_period,
                round: 2,
                pbft_gas_limit: 1_000_000,
                extra_data_required: false,
                pillar_block_required: false,
            },
        )
        .unwrap();
    assert_eq!(
        result.status,
        PbftLeaderSelectionStatus::Selected,
        "{result:?}"
    );
    assert!(result.selected);
    assert_eq!(result.selected_vote.hash, vote_hash);
    assert_eq!(result.selected_block_rlp, block_rlp);
    assert!(
        service
            .proposed_blocks()
            .read()
            .unwrap()
            .get(selected_period, link.block_hash)
            .unwrap()
            .is_valid
    );
}

#[test]
fn select_leader_composed_rejected() {
    let (service, storage) = test_service("select_composed_rejected");
    let final_chain = test_final_chain(&storage);
    let dag_transaction_service = test_dag_transaction_service(&storage);
    let (block_rlp, link) = composed_signed_pbft_block(12);
    let block_hash: [u8; 32] = link.block_hash.into();

    insert_proposal_vote(&service, block_hash, NODE_SECRET, 4);
    insert_proposed_block(
        &service,
        block_hash,
        link.pivot_dag_block_hash.into(),
        block_rlp,
    );

    let result = service
        .select_leader_composed(
            &final_chain,
            &dag_transaction_service,
            PbftComposedLeaderSelectionRequest {
                period: 12,
                round: 2,
                pbft_gas_limit: 1_000_000,
                extra_data_required: false,
                pillar_block_required: false,
            },
        )
        .unwrap();
    assert_eq!(result.status, PbftLeaderSelectionStatus::NoEligible);
    assert!(!result.selected);
    assert!(
        !service
            .proposed_blocks()
            .read()
            .unwrap()
            .get(12, H256::from(block_hash))
            .unwrap()
            .is_valid
    );
}
