//! Checks the sorted proof hash, contract calldata and Magnolia activation boundary.

use super::*;

#[test]
fn plans_call_data_and_canonical_hash_for_matching_votes() {
    let planner = SlashingProofPlanner::new(true, 0, 1000, 100).unwrap();

    let plan = planner.plan_double_voting_proof(input(2, 1));

    assert!(plan.should_submit);
    assert_eq!(plan.status, DoubleVotingProofPlanStatus::Planned);
    assert_eq!(plan.proof_hash, double_voting_proof_hash(hash(1), hash(2)));
    assert_eq!(plan.wallet_index, 0);
    assert_eq!(plan.nonce, U256::from(7));
    assert_eq!(
        &plan.call_data[..4],
        &function_selector(DOUBLE_VOTING_PROOF_FUNCTION)
    );
    assert_eq!(plan.contract_address, SLASHING_CONTRACT);
    assert_eq!(plan.value, U256::zero());
    assert_eq!(plan.gas_limit, DOUBLE_VOTING_GAS_LIMIT);
    assert_eq!(plan.call_data.len(), 4 + 2 * WORD_SIZE + 2 * 2 * WORD_SIZE);
}

#[test]
fn fixture_canonical_proof_hash_matches_legacy_sorted_rlp_pair() {
    let planner = SlashingProofPlanner::new(true, 0, 1000, 100).unwrap();
    let expected = h256_hex("3adcdeea9dd9a4219614e50270f3aba4ab10f39f111bfb028dadeee274cdabd9");

    let forward = planner.plan_double_voting_proof(input(0x22, 0x11));
    let reverse = planner.plan_double_voting_proof(input(0x11, 0x22));

    assert_eq!(forward.proof_hash, expected);
    assert_eq!(reverse.proof_hash, expected);
}

#[test]
fn fixture_call_data_matches_legacy_solidity_bytes_layout() {
    let planner = SlashingProofPlanner::new(true, 0, 1000, 100).unwrap();
    let proof = input(0x11, 0x22);

    let plan = planner.plan_double_voting_proof(proof);

    assert_eq!(
        plan.call_data,
        hex_bytes(concat!(
            "fac7c94a",
            "0000000000000000000000000000000000000000000000000000000000000040",
            "0000000000000000000000000000000000000000000000000000000000000080",
            "0000000000000000000000000000000000000000000000000000000000000002",
            "c101000000000000000000000000000000000000000000000000000000000000",
            "0000000000000000000000000000000000000000000000000000000000000002",
            "c102000000000000000000000000000000000000000000000000000000000000"
        ))
    );
}

#[test]
fn rejects_disabled_reporting_or_mismatched_slot() {
    let disabled = SlashingProofPlanner::new(false, 11, 1000, 100).unwrap();
    assert_eq!(
        disabled.plan_double_voting_proof(input(1, 2)).status,
        DoubleVotingProofPlanStatus::Disabled
    );

    let planner = SlashingProofPlanner::new(true, 0, 1000, 100).unwrap();
    let mut mismatched = input(1, 2);
    mismatched.vote_b_round = 3;
    assert_eq!(
        planner.plan_double_voting_proof(mismatched).status,
        DoubleVotingProofPlanStatus::MismatchedVoteCoordinates
    );
}

#[test]
fn enforces_magnolia_vote_a_boundary_before_slot_validation() {
    let planner = SlashingProofPlanner::new(true, 10, 1000, 100).unwrap();

    let activation_plan = planner.plan_double_voting_proof(input(1, 2));
    assert_eq!(activation_plan.status, DoubleVotingProofPlanStatus::Planned);

    let mut before_activation = input(3, 4);
    before_activation.vote_a_period = 9;
    before_activation.vote_b_period = 8;
    assert_eq!(
        planner.plan_double_voting_proof(before_activation).status,
        DoubleVotingProofPlanStatus::BeforeMagnoliaActivation
    );

    let mut vote_b_before_activation = input(5, 6);
    vote_b_before_activation.vote_b_period = 9;
    assert_eq!(
        planner
            .plan_double_voting_proof(vote_b_before_activation)
            .status,
        DoubleVotingProofPlanStatus::MismatchedVoteCoordinates,
        "the legacy activation gate checks vote A only"
    );
    assert!(planner.submitted_proofs.is_empty());
    assert!(planner.submitted_order.is_empty());
}

#[test]
fn supports_maximum_magnolia_activation_period_without_overflow() {
    let planner = SlashingProofPlanner::new(true, u64::MAX, 1000, 100).unwrap();
    assert_eq!(
        planner.plan_double_voting_proof(input(1, 2)).status,
        DoubleVotingProofPlanStatus::BeforeMagnoliaActivation
    );

    let mut at_activation = input(3, 4);
    at_activation.vote_a_period = u64::MAX;
    at_activation.vote_b_period = u64::MAX;
    assert_eq!(
        planner.plan_double_voting_proof(at_activation).status,
        DoubleVotingProofPlanStatus::Planned
    );
}

#[test]
fn selects_first_funded_submitter() {
    let planner = SlashingProofPlanner::new(true, 0, 1000, 100).unwrap();
    let mut proof = input(1, 2);
    proof.submitters = vec![
        SlashingSubmitterFact {
            wallet_index: 0,
            nonce: U256::from(1),
            balance: U256::zero(),
        },
        SlashingSubmitterFact {
            wallet_index: 1,
            nonce: U256::from(9),
            balance: U256::from(5),
        },
    ];

    let plan = planner.plan_double_voting_proof(proof);

    assert!(plan.should_submit);
    assert_eq!(plan.wallet_index, 1);
    assert_eq!(plan.nonce, U256::from(9));
}
