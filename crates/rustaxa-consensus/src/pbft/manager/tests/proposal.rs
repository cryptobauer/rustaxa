//! Checks proposal decisions and correct DAG ordering.

use super::*;

#[test]
fn proposal_session_builds_null_anchor_when_ghost_is_empty() {
    let mut fact = proposal_fact();
    fact.ghost_path.clear();
    let mut session = create_pbft_manager_proposal_session(fact);

    let step = next_pbft_manager_proposal_session(&mut session);

    assert_eq!(step.action, PbftManagerProposalAction::BuildProposal);
    assert_eq!(step.status, PbftManagerProposalStatus::BuildReady);
    assert!(step.selected_null_anchor);
    assert_eq!(step.anchor_hash, H256::zero());
    assert_eq!(step.order_hash, H256::zero());
    assert_eq!(step.eligible_wallet_indices, vec![2]);
}

#[test]
fn proposal_session_skips_when_no_wallet_is_eligible() {
    let mut fact = proposal_fact();
    for wallet in &mut fact.wallets {
        wallet.sortition_valid = false;
    }
    let mut session = create_pbft_manager_proposal_session(fact);

    let step = next_pbft_manager_proposal_session(&mut session);

    assert_eq!(step.action, PbftManagerProposalAction::SkipProposal);
    assert_eq!(step.status, PbftManagerProposalStatus::NoEligibleWallet);
}

#[test]
fn proposal_session_skips_missing_required_facts() {
    let mut final_chain_fact = proposal_fact();
    final_chain_fact.final_chain_hash_valid = false;
    let mut final_chain_session = create_pbft_manager_proposal_session(final_chain_fact);
    assert_eq!(
        next_pbft_manager_proposal_session(&mut final_chain_session).status,
        PbftManagerProposalStatus::MissingFinalChainHash
    );

    let mut extra_data_fact = proposal_fact();
    extra_data_fact.extra_data_required = true;
    extra_data_fact.extra_data_available = false;
    let mut extra_data_session = create_pbft_manager_proposal_session(extra_data_fact);
    assert_eq!(
        next_pbft_manager_proposal_session(&mut extra_data_session).status,
        PbftManagerProposalStatus::MissingExtraData
    );
}

#[test]
fn proposal_session_requests_dag_order_and_computes_order_hash() {
    let mut session = create_pbft_manager_proposal_session(proposal_fact());

    let request = next_pbft_manager_proposal_session(&mut session);
    assert_eq!(request.action, PbftManagerProposalAction::RequestDagOrder);
    assert_eq!(request.requested_anchor_hash, H256::from_low_u64_be(3));

    let build = report_pbft_manager_proposal_dag_order(
        &mut session,
        proposal_report(3, vec![dag_block(2, 10), dag_block(3, 10)]),
    );

    assert_eq!(build.action, PbftManagerProposalAction::BuildProposal);
    assert_eq!(build.anchor_hash, H256::from_low_u64_be(3));
    assert_eq!(build.dag_blocks_included, 2);
    assert_ne!(build.order_hash, H256::zero());
    assert_eq!(build.final_chain_hash, H256::from_low_u64_be(200));
}

#[test]
fn proposal_session_recomputes_order_when_gas_clipping_changes_anchor() {
    let mut fact = proposal_fact();
    fact.pbft_gas_limit = 50;
    let mut session = create_pbft_manager_proposal_session(fact);

    let request = next_pbft_manager_proposal_session(&mut session);
    assert_eq!(request.requested_anchor_hash, H256::from_low_u64_be(3));

    let recompute = report_pbft_manager_proposal_dag_order(
        &mut session,
        proposal_report(3, vec![dag_block(2, 40), dag_block(3, 40)]),
    );
    assert_eq!(recompute.action, PbftManagerProposalAction::RequestDagOrder);
    assert_eq!(recompute.requested_anchor_hash, H256::from_low_u64_be(2));

    let build = report_pbft_manager_proposal_dag_order(
        &mut session,
        proposal_report(2, vec![dag_block(2, 40)]),
    );
    assert_eq!(build.action, PbftManagerProposalAction::BuildProposal);
    assert_eq!(build.anchor_hash, H256::from_low_u64_be(2));
    assert_eq!(build.dag_blocks_included, 1);
}

#[test]
fn proposal_session_rejects_missing_or_mismatched_dag_order() {
    let mut missing_session = create_pbft_manager_proposal_session(proposal_fact());
    let request = next_pbft_manager_proposal_session(&mut missing_session);
    let missing = report_pbft_manager_proposal_dag_order(
        &mut missing_session,
        PbftManagerProposalDagOrderReport {
            anchor_hash: request.requested_anchor_hash,
            dag_blocks: Vec::new(),
            order_available: false,
        },
    );
    assert_eq!(missing.status, PbftManagerProposalStatus::MissingDagOrder);

    let mut mismatch_session = create_pbft_manager_proposal_session(proposal_fact());
    let _ = next_pbft_manager_proposal_session(&mut mismatch_session);
    let mismatch = report_pbft_manager_proposal_dag_order(
        &mut mismatch_session,
        proposal_report(9, vec![dag_block(9, 1)]),
    );
    assert_eq!(
        mismatch.status,
        PbftManagerProposalStatus::InvalidBridgeFacts
    );
}
