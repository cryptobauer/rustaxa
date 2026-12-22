//! Checks native DAG preparation and proposal order requests.

use super::*;

#[test]
fn candidate_dag_preparation_validates_then_short_circuits_by_anchor() -> Result<()> {
    let (path, storage) = temp_storage("rustaxa_consensus_pbft_candidate_dag_owner");
    let service = PbftService::restore(storage.clone(), config(1))?;
    let dag = dag_service(storage.clone());
    let genesis = H256::repeat_byte(1);
    let block_rlp = candidate_dag_block_rlp(genesis, 42);
    let block = dag_manager_block_from_rlp(&block_rlp)?;
    dag.lock_dag()?.state.add_block(block.clone())?;
    save_dag_block_to_storage(storage.as_ref(), block.hash, 1, 0, &block_rlp)?;
    let prepared = dag
        .prepare_pbft_candidate_payload(1, block.hash)?
        .expect("candidate payload");
    let order_hash = pbft_candidate_dag_order_hash(&prepared.payload);

    assert_eq!(
        service.prepare_candidate_dag(&dag, 1, block.hash, H256::zero(), 100)?,
        PbftCandidateDagPreparationStatus::OrderHashInvalid
    );
    assert!(
        service
            .cached_candidate_dag_payload(&dag, block.hash)
            .is_err()
    );
    assert_eq!(
        service.prepare_candidate_dag(&dag, 1, block.hash, order_hash, 100)?,
        PbftCandidateDagPreparationStatus::Valid
    );
    assert_eq!(
        service.cached_candidate_dag_payload(&dag, block.hash)?,
        prepared.payload
    );
    assert_eq!(
        service.prepare_candidate_dag(&dag, 999, block.hash, H256::zero(), 0)?,
        PbftCandidateDagPreparationStatus::Valid
    );
    assert_eq!(
        service.prepare_candidate_dag(&dag, 1, H256::repeat_byte(9), H256::zero(), 100)?,
        PbftCandidateDagPreparationStatus::Missing
    );

    drop(dag);
    drop(service);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn candidate_dag_preparation_rejects_divergent_overweight_order_without_cache() -> Result<()> {
    let (path, storage) = temp_storage("rustaxa_consensus_pbft_candidate_dag_weight");
    let service = PbftService::restore(storage.clone(), config(1))?;
    let dag = dag_service(storage.clone());
    let genesis = H256::repeat_byte(1);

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
    assert!(ghost.len() > 1);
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

    assert_eq!(
        service.prepare_candidate_dag(&dag, 2, divergent, order_hash, 41)?,
        PbftCandidateDagPreparationStatus::WeightInvalid
    );
    assert!(
        service
            .cached_candidate_dag_payload(&dag, divergent)
            .is_err()
    );
    assert_eq!(
        service
            .manager_state()
            .state
            .cached_anchor_dag_order_count(),
        0
    );

    drop(dag);
    drop(service);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn proposal_session_native_dag_drain_builds_valid_order() -> Result<()> {
    let (path, storage) = temp_storage("rustaxa_consensus_proposal_native_dag_valid");
    let service = PbftService::restore(storage.clone(), config(1))?;
    let dag = dag_service(storage.clone());
    let genesis = H256::repeat_byte(1);
    let block_rlp = candidate_dag_block_rlp(genesis, 42);
    let block = dag_manager_block_from_rlp(&block_rlp)?;
    dag.lock_dag()?.state.add_block(block.clone())?;
    save_dag_block_to_storage(storage.as_ref(), block.hash, 1, 0, &block_rlp)?;
    let prepared = dag
        .prepare_pbft_candidate_payload(1, block.hash)?
        .expect("proposal order");
    let expected_order_hash = pbft_candidate_dag_order_hash(&prepared.payload);

    service.complete_bootstrap();
    service.begin_proposal_session(native_proposal_fact(
        1,
        genesis,
        vec![genesis, block.hash],
        100,
    ));
    let step = service
        .proposal_session_next_with_dag(&dag)?
        .expect("proposal step");
    assert_eq!(step.action, PbftManagerProposalAction::BuildProposal);
    assert_eq!(step.anchor_hash, block.hash);
    assert_eq!(step.order_hash, expected_order_hash);
    assert_eq!(step.dag_blocks_included, 1);
    assert_eq!(step.eligible_wallet_indices, vec![7]);

    drop(dag);
    drop(service);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn proposal_session_stale_generation_preserves_same_and_different_period_replacements() {
    let (path, storage) = temp_storage("rustaxa_consensus_proposal_generation");
    let service = PbftService::restore(storage.clone(), config(1)).expect("PBFT service");
    let genesis = H256::repeat_byte(1);
    let anchor = H256::repeat_byte(0x93);
    service.complete_bootstrap();

    for replacement_period in [1, 2] {
        service.begin_proposal_session(native_proposal_fact(
            1,
            genesis,
            vec![genesis, anchor],
            100,
        ));
        let (generation, request) = {
            let mut manager = service.manager_state();
            let generation = manager.proposal_session_generation;
            let request = next_pbft_manager_proposal_session(
                manager.proposal_session.as_mut().expect("original cursor"),
            );
            (generation, request)
        };
        assert_eq!(request.action, PbftManagerProposalAction::RequestDagOrder);

        service.begin_proposal_session(native_proposal_fact(
            replacement_period,
            genesis,
            vec![genesis, anchor],
            100,
        ));
        let stale = service
            .report_proposal_dag_order_for_generation(
                generation,
                PbftManagerProposalDagOrderReport {
                    anchor_hash: request.requested_anchor_hash,
                    dag_blocks: Vec::new(),
                    order_available: false,
                },
                0,
                0,
            )
            .expect("stale result");
        assert_eq!(stale.action, PbftManagerProposalAction::ContractError);
        assert_eq!(stale.error_code, "PBFT_MANAGER_PROPOSAL_STALE_CURSOR");

        let replacement = service
            .proposal_session_next()
            .expect("replacement survives");
        assert_eq!(
            replacement.action,
            PbftManagerProposalAction::RequestDagOrder
        );
        assert_eq!(replacement.requested_anchor_hash, anchor);
    }

    drop(service);
    drop(storage);
    std::fs::remove_dir_all(path).expect("temporary storage cleanup");
}

#[test]
fn proposal_session_native_dag_drain_reports_missing_order() -> Result<()> {
    let (path, storage) = temp_storage("rustaxa_consensus_proposal_native_dag_missing");
    let service = PbftService::restore(storage.clone(), config(1))?;
    let dag = dag_service(storage.clone());
    let genesis = H256::repeat_byte(1);
    let missing = H256::repeat_byte(0x91);

    service.complete_bootstrap();
    service.begin_proposal_session(native_proposal_fact(
        1,
        genesis,
        vec![genesis, missing],
        100,
    ));
    let step = service
        .proposal_session_next_with_dag(&dag)?
        .expect("missing-order step");
    assert_eq!(step.action, PbftManagerProposalAction::SkipProposal);
    assert_eq!(
        step.status,
        crate::pbft::manager::PbftManagerProposalStatus::MissingDagOrder
    );
    assert_eq!(step.error_code, "PBFT_MANAGER_PROPOSAL_MISSING_DAG_ORDER");

    drop(dag);
    drop(service);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn proposal_session_native_dag_drain_reanchors_and_recomputes_order() -> Result<()> {
    let (path, storage) = temp_storage("rustaxa_consensus_proposal_native_dag_reanchor");
    let service = PbftService::restore(storage.clone(), config(1))?;
    let dag = dag_service(storage.clone());
    let genesis = H256::repeat_byte(1);
    let first_rlp = candidate_dag_block_rlp_at_level(genesis, 1, 40);
    let first = dag_manager_block_from_rlp(&first_rlp)?;
    dag.lock_dag()?.state.add_block(first.clone())?;
    save_dag_block_to_storage(storage.as_ref(), first.hash, 1, 0, &first_rlp)?;
    let second_rlp = candidate_dag_block_rlp_at_level(first.hash, 2, 80);
    let second = dag_manager_block_from_rlp(&second_rlp)?;
    dag.lock_dag()?.state.add_block(second.clone())?;
    save_dag_block_to_storage(storage.as_ref(), second.hash, 2, 0, &second_rlp)?;
    let first_prepared = dag
        .prepare_pbft_candidate_payload(1, first.hash)?
        .expect("reanchored order");
    let expected_order_hash = pbft_candidate_dag_order_hash(&first_prepared.payload);

    service.complete_bootstrap();
    service.begin_proposal_session(native_proposal_fact(
        1,
        genesis,
        vec![genesis, first.hash, second.hash],
        50,
    ));
    let step = service
        .proposal_session_next_with_dag(&dag)?
        .expect("reanchored build step");
    assert_eq!(step.action, PbftManagerProposalAction::BuildProposal);
    assert_eq!(step.anchor_hash, first.hash);
    assert_eq!(step.order_hash, expected_order_hash);
    assert_eq!(step.dag_blocks_included, 1);

    drop(dag);
    drop(service);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn proposal_session_native_dag_error_preserves_pending_request() -> Result<()> {
    let (path, storage) = temp_storage("rustaxa_consensus_proposal_native_dag_error");
    let service = PbftService::restore(storage.clone(), config(1))?;
    let dag = dag_service(storage.clone());
    let genesis = H256::repeat_byte(1);
    let malformed_hash = H256::repeat_byte(0x92);
    dag.lock_dag()?.state.add_block(DagManagerBlock {
        hash: malformed_hash,
        pivot: genesis,
        tips: Vec::new(),
        level: 1,
        difficulty: 1,
    })?;
    save_dag_block_to_storage(storage.as_ref(), malformed_hash, 1, 0, &[0x80])?;

    service.complete_bootstrap();
    service.begin_proposal_session(native_proposal_fact(
        1,
        genesis,
        vec![genesis, malformed_hash],
        100,
    ));
    let error = service
        .proposal_session_next_with_dag(&dag)
        .expect_err("malformed canonical block must abort native drain");
    assert!(error.to_string().contains("PBFT_PROPOSAL_DAG_BLOCK_DECODE"));
    let pending = service
        .proposal_session_next()
        .expect("pending request remains retryable");
    assert_eq!(pending.action, PbftManagerProposalAction::RequestDagOrder);
    assert_eq!(pending.requested_anchor_hash, malformed_hash);

    drop(dag);
    drop(service);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn fresh_proposal_reanchors_only_on_distinct_hash_overflow() -> Result<()> {
    let (path, storage) = temp_storage("rustaxa_consensus_proposal_hash_budget");
    let service = PbftService::restore(storage.clone(), config(1))?;
    let dag = dag_service(storage.clone());
    let genesis = H256::repeat_byte(1);
    let mut ghost = vec![genesis];
    let mut pivot = genesis;
    let a = H256::repeat_byte(11);
    let b = H256::repeat_byte(12);
    for (level, hashes) in [(1, vec![a]), (2, vec![a]), (3, vec![b])] {
        let bytes = super::block_support::proposal_block_with_hashes(pivot, level, 1, &hashes);
        let block = dag_manager_block_from_rlp(&bytes)?;
        pivot = block.hash;
        dag.lock_dag()?.state.add_block(block)?;
        save_dag_block_to_storage(storage.as_ref(), pivot, level, 0, &bytes)?;
        ghost.push(pivot);
    }
    service.complete_bootstrap();
    for (limit, index) in [(2, 3), (1, 2), (0, 1)] {
        service.begin_proposal_session(native_proposal_fact(1, genesis, ghost.clone(), 100));
        let step = service
            .proposal_with_hash_limit(&dag, limit, || false)?
            .expect("proposal");
        let expected = dag
            .prepare_pbft_candidate_payload(1, ghost[index])?
            .expect("full order");
        assert_eq!(step.action, PbftManagerProposalAction::BuildProposal);
        assert_eq!(step.anchor_hash, ghost[index]);
        assert_eq!(
            step.order_hash,
            pbft_candidate_dag_order_hash(&expected.payload)
        );
        assert_eq!(step.dag_blocks_included, index as u64);
    }
    drop(dag);
    drop(service);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn finalized_hash_still_uses_a_proposal_prefix_slot() -> Result<()> {
    let (path, storage) = temp_storage("rustaxa_consensus_proposal_finalized_prefix");
    let dag = dag_service(storage.clone());
    let genesis = H256::repeat_byte(1);
    let (members, blocks, prior_transaction) =
        super::block_support::finalized_prefix_candidate(&dag, &storage, genesis)?;

    assert!(!storage.transaction().finalized(members[0])?);
    assert_eq!(
        super::block_support::nonfinalized_references(&storage, &members, 2)?,
        2
    );

    storage
        .transaction()
        .write_location(members[0], 1, 0, false)?;
    assert!(storage.transaction().finalized(members[0])?);
    assert_eq!(
        storage.transaction().by_period_position_rlp(1, 0)?,
        Some(prior_transaction)
    );
    super::block_support::assert_finalized_prefix_selection(
        &dag,
        storage.clone(),
        genesis,
        members,
        blocks,
    )?;

    drop(dag);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn fresh_order_target_preserves_the_full_candidate_for_peer_checks() -> Result<()> {
    let (path, storage) = temp_storage("rustaxa_consensus_fresh_order_target");
    let service = PbftService::restore(storage.clone(), config(1))?;
    let dag = dag_service(storage.clone());
    let genesis = H256::repeat_byte(1);
    let mut ghost = vec![genesis];
    let mut pivot = genesis;
    for (level, range) in [
        (1, 1..4097),
        (2, 4097..8193),
        (3, 8192..8194),
        (4, 8194..12289),
        (5, 12289..15001),
        (6, 15001..15002),
    ] {
        let hashes = range.map(H256::from_low_u64_be).collect::<Vec<_>>();
        let bytes = super::block_support::proposal_block_with_hashes(pivot, level, 1, &hashes);
        let block = dag_manager_block_from_rlp(&bytes)?;
        pivot = block.hash;
        dag.lock_dag()?.state.add_block(block)?;
        save_dag_block_to_storage(storage.as_ref(), pivot, level, 0, &bytes)?;
        ghost.push(pivot);
    }
    service.complete_bootstrap();
    service.begin_proposal_session(native_proposal_fact(1, genesis, ghost.clone(), 100));
    let step = service
        .proposal_session_next_with_dag(&dag)?
        .expect("proposal");
    let expected = dag
        .prepare_pbft_candidate_payload(1, ghost[2])?
        .expect("prefix anchor");
    assert_eq!(step.anchor_hash, ghost[2]);
    assert_eq!(
        step.order_hash,
        pbft_candidate_dag_order_hash(&expected.payload)
    );
    for path in [&ghost[..6], &ghost[..]] {
        service.begin_proposal_session(native_proposal_fact(1, genesis, path.to_vec(), 100));
        let early = service
            .proposal_session_with_slack(&dag, || true)?
            .expect("early proposal");
        let limit = dag
            .prepare_pbft_candidate_payload(1, ghost[5])?
            .expect("larger order");
        assert_eq!(early.anchor_hash, ghost[5]);
        assert_eq!(
            early.order_hash,
            pbft_candidate_dag_order_hash(&limit.payload)
        );
    }
    service.begin_proposal_session(native_proposal_fact(1, genesis, ghost[..6].to_vec(), 100));
    let early = std::cell::Cell::new(true);
    let late = service
        .proposal_session_with_slack(&dag, || early.replace(false))?
        .expect("proposal after order capture consumed the available time");
    assert_eq!(late.anchor_hash, step.anchor_hash);
    assert_eq!(late.order_hash, step.order_hash);
    service.begin_proposal_session(native_proposal_fact(1, genesis, ghost.clone(), 3));
    let limited = service
        .proposal_session_with_slack(&dag, || true)?
        .expect("gas limited proposal");
    assert_eq!(limited.anchor_hash, ghost[3]);
    let full = dag
        .prepare_pbft_candidate_payload(1, pivot)?
        .expect("original anchor");
    let full_hash = pbft_candidate_dag_order_hash(&full.payload);
    assert_ne!(step.order_hash, full_hash);
    assert_eq!(
        service.prepare_candidate_dag(&dag, 1, pivot, full_hash, 100)?,
        PbftCandidateDagPreparationStatus::Valid
    );
    drop(dag);
    drop(service);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn hash_overflow_only_moves_to_a_strict_ghost_predecessor() {
    use crate::pbft::manager::report_local_proposal_order;
    let [genesis, a, c, b] = [1, 2, 3, 4].map(H256::repeat_byte);
    let report = PbftManagerProposalDagOrderReport {
        anchor_hash: c,
        dag_blocks: [a, c, b]
            .map(|hash| PbftManagerProposalDagBlockFact {
                hash,
                gas_estimation: 1,
            })
            .to_vec(),
        order_available: true,
    };
    let mut session = create_pbft_manager_proposal_session(native_proposal_fact(
        1,
        genesis,
        vec![genesis, a, b, c],
        100,
    ));
    assert_eq!(
        next_pbft_manager_proposal_session(&mut session).requested_anchor_hash,
        c
    );
    let retry = report_local_proposal_order(&mut session, report.clone(), 2, 2);
    assert_eq!(retry.action, PbftManagerProposalAction::RequestDagOrder);
    assert_eq!(retry.requested_anchor_hash, a);

    let mut session = create_pbft_manager_proposal_session(native_proposal_fact(
        1,
        genesis,
        vec![genesis, a, b, c],
        2,
    ));
    assert_eq!(
        next_pbft_manager_proposal_session(&mut session).requested_anchor_hash,
        c
    );
    let retry = report_local_proposal_order(&mut session, report.clone(), 2, 3);
    assert_eq!(retry.action, PbftManagerProposalAction::RequestDagOrder);
    assert_eq!(retry.requested_anchor_hash, a);

    let mut fact = native_proposal_fact(2, genesis, vec![a], 100);
    fact.last_period_dag_anchor_hash = a;
    fact.has_non_finalized_fallback = true;
    fact.non_finalized_fallback_hash = c;
    let mut session = create_pbft_manager_proposal_session(fact);
    assert_eq!(
        next_pbft_manager_proposal_session(&mut session).requested_anchor_hash,
        c
    );
    let step = report_local_proposal_order(&mut session, report, 2, 2);
    assert_eq!(step.action, PbftManagerProposalAction::BuildProposal);
    assert_eq!(step.anchor_hash, c);
}
