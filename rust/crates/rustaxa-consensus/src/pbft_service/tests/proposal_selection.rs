//! Checks selection and ranking of local proposals.

use super::*;

#[test]
fn local_proposal_selection_composes_vote_block_and_ranking() -> Result<()> {
    let (path, storage) = temp_storage("rustaxa_consensus_local_proposal_selection");
    let service = PbftService::restore(storage.clone(), config(1))?;
    let dag = dag_service(storage.clone());
    let final_chain = final_chain_with_vote_validator_and_delay(
        storage.clone(),
        voter_from_secret(&NODE_SECRET),
        vrf::public_key_from_secret(&VRF_SECRET)?,
        20_000,
        2,
    );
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
    let vote = service.generate_signed_vote_with_weight(
        &final_chain,
        PbftVoteGenerationInput {
            block_hash: link.block_hash,
            vote_type: PbftVoteType::Propose,
            period: 1,
            round: 2,
            step: 1,
            node_secret: NODE_SECRET,
            vrf_secret: VRF_SECRET,
            expected_voter: voter_from_secret(&NODE_SECRET).into(),
            expected_vrf_public_key: vrf::public_key_from_secret(&VRF_SECRET)?,
        },
        service.committee_size,
        service.number_of_proposers,
    )?;
    assert!(vote.has_weight && vote.weight > 0);
    let (vote_validation, _) = service.validate_verified_vote_with_final_chain_internal(
        &final_chain,
        &vote.vote_rlp,
        PbftVoteAdmissionValidationRequest {
            strict_vrf: true,
            committee_size: service.committee_size,
            number_of_proposers: service.number_of_proposers,
            has_preverified_weight: false,
            preverified_weight: 0,
        },
        false,
    )?;
    assert!(vote_validation.accepted, "{vote_validation:?}");

    let mut mismatched_weight = RlpStream::new_list(4);
    let weighted_vote = Rlp::new(&vote.vote_rlp);
    for index in 0..3 {
        mismatched_weight.append_raw(weighted_vote.at(index)?.as_raw(), 1);
    }
    mismatched_weight.append(&vote.weight.saturating_add(1));
    let mismatched_weight = mismatched_weight.out().to_vec();
    let unweighted_vote = build_slashing_pbft_vote_payload(&vote.vote_rlp)?.vote_rlp;

    let result = service.select_local_proposal_candidate(
        &final_chain,
        &dag,
        PbftLocalProposalSelectionRequest {
            candidates: vec![PbftLocalProposalCandidate {
                block_rlp: block_rlp.clone(),
                vote_rlp: vote.vote_rlp.clone(),
            }],
            period: 1,
            round: 2,
            pbft_gas_limit: u64::MAX,
            extra_data_required: false,
            pillar_block_required: false,
        },
    )?;
    assert!(result.selected, "{result:?}");
    assert_eq!(result.selected_index, 0);
    assert!(service.proposed_block(1, link.block_hash).is_none());

    let ineligible_vote = generate_pbft_vote(PbftVoteGenerationInput {
        block_hash: link.block_hash,
        vote_type: PbftVoteType::Propose,
        period: 1,
        round: 2,
        step: 1,
        node_secret: NODE_SECRET_TWO,
        vrf_secret: VRF_SECRET,
        expected_voter: voter_from_secret(&NODE_SECRET_TWO).into(),
        expected_vrf_public_key: vrf::public_key_from_secret(&VRF_SECRET)?,
    })?;
    let mut weighted_ineligible = RlpStream::new_list(4);
    let ineligible_rlp = Rlp::new(&ineligible_vote.vote_rlp);
    for index in 0..3 {
        weighted_ineligible.append_raw(ineligible_rlp.at(index)?.as_raw(), 1);
    }
    weighted_ineligible.append(&1_u64);
    let after_ineligible = service.select_local_proposal_candidate(
        &final_chain,
        &dag,
        PbftLocalProposalSelectionRequest {
            candidates: vec![
                PbftLocalProposalCandidate {
                    block_rlp: block_rlp.clone(),
                    vote_rlp: weighted_ineligible.out().to_vec(),
                },
                PbftLocalProposalCandidate {
                    block_rlp: block_rlp.clone(),
                    vote_rlp: vote.vote_rlp.clone(),
                },
            ],
            period: 1,
            round: 2,
            pbft_gas_limit: u64::MAX,
            extra_data_required: false,
            pillar_block_required: false,
        },
    )?;
    assert!(after_ineligible.selected, "{after_ineligible:?}");
    assert_eq!(after_ineligible.selected_index, 1);

    for invalid_vote in [mismatched_weight, unweighted_vote] {
        let error = service
            .select_local_proposal_candidate(
                &final_chain,
                &dag,
                PbftLocalProposalSelectionRequest {
                    candidates: vec![PbftLocalProposalCandidate {
                        block_rlp: block_rlp.clone(),
                        vote_rlp: invalid_vote,
                    }],
                    period: 1,
                    round: 2,
                    pbft_gas_limit: u64::MAX,
                    extra_data_required: false,
                    pillar_block_required: false,
                },
            )
            .expect_err("missing or mismatched embedded weight must fail closed");
        assert!(
            error
                .to_string()
                .contains("PBFT_LOCAL_PROPOSAL_EMBEDDED_WEIGHT_MISMATCH")
        );
        assert!(service.proposed_block(1, link.block_hash).is_none());
    }

    drop(final_chain);
    drop(service);
    drop(dag);
    let _ = std::fs::remove_dir_all(path);
    Ok(())
}

#[test]
fn local_proposal_selection_returns_typed_empty_result() -> Result<()> {
    let (path, storage) = temp_storage("rustaxa_consensus_local_proposal_empty");
    let service = PbftService::restore(storage.clone(), config(1))?;
    let dag = dag_service(storage.clone());
    let final_chain = final_chain_with_pillar_voters_and_delay(storage, &[], 2);
    let result = service.select_local_proposal_candidate(
        &final_chain,
        &dag,
        PbftLocalProposalSelectionRequest {
            candidates: Vec::new(),
            period: 1,
            round: 2,
            pbft_gas_limit: u64::MAX,
            extra_data_required: false,
            pillar_block_required: false,
        },
    )?;
    assert!(!result.selected);
    assert_eq!(result.selected_index, 0);
    assert_eq!(result.error_code, "PBFT_MANAGER_LEADER_EMPTY");

    drop(final_chain);
    drop(service);
    drop(dag);
    let _ = std::fs::remove_dir_all(path);
    Ok(())
}

#[test]
fn local_proposal_selection_returns_one_winner_for_two_eligible_wallets() -> Result<()> {
    let (path, storage) = temp_storage("rustaxa_consensus_local_proposal_two_wallets");
    let mut service_config = config(1);
    service_config.committee_size = 100;
    service_config.number_of_proposers = 100;
    let service = PbftService::restore(storage.clone(), service_config)?;
    let dag = dag_service(storage.clone());
    let final_chain = final_chain_with_vote_validators_and_delay(
        storage.clone(),
        &[
            (
                voter_from_secret(&NODE_SECRET),
                vrf::public_key_from_secret(&VRF_SECRET)?,
                20_000,
            ),
            (
                voter_from_secret(&NODE_SECRET_TWO),
                vrf::public_key_from_secret(&VRF_SECRET)?,
                20_000,
            ),
        ],
        2,
    );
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
    let mut candidates = Vec::new();
    for (node_secret, vrf_secret) in [(NODE_SECRET, VRF_SECRET), (NODE_SECRET_TWO, VRF_SECRET)] {
        let vote = service.generate_signed_vote_with_weight(
            &final_chain,
            PbftVoteGenerationInput {
                block_hash: link.block_hash,
                vote_type: PbftVoteType::Propose,
                period: 1,
                round: 2,
                step: 1,
                node_secret,
                vrf_secret,
                expected_voter: voter_from_secret(&node_secret).into(),
                expected_vrf_public_key: vrf::public_key_from_secret(&vrf_secret)?,
            },
            service.committee_size,
            service.number_of_proposers,
        )?;
        assert!(
            vote.accepted && vote.has_weight && vote.weight > 0,
            "{vote:?}"
        );
        candidates.push(PbftLocalProposalCandidate {
            block_rlp: block_rlp.clone(),
            vote_rlp: vote.vote_rlp,
        });
    }
    let result = service.select_local_proposal_candidate(
        &final_chain,
        &dag,
        PbftLocalProposalSelectionRequest {
            candidates,
            period: 1,
            round: 2,
            pbft_gas_limit: u64::MAX,
            extra_data_required: false,
            pillar_block_required: false,
        },
    )?;
    assert!(result.selected, "{result:?}");
    assert!(result.selected_index < 2);

    drop(final_chain);
    drop(service);
    drop(dag);
    let _ = std::fs::remove_dir_all(path);
    Ok(())
}
