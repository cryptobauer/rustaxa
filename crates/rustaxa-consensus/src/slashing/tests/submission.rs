//! Checks that only successful submissions enter the shared duplicate cache.

use super::*;

#[test]
fn rejects_when_no_submitter_has_balance() {
    let planner = SlashingProofPlanner::new(true, 0, 1000, 100).unwrap();
    let mut proof = input(1, 2);
    proof.submitters[0].balance = U256::zero();

    let plan = planner.plan_double_voting_proof(proof);

    assert_eq!(plan.status, DoubleVotingProofPlanStatus::NoFundedSubmitter);
    assert!(!plan.should_submit);
}

#[test]
fn marks_submitted_only_after_success_and_rejects_duplicates() {
    let mut planner = SlashingProofPlanner::new(true, 0, 1000, 100).unwrap();
    let proof = input(1, 2);
    let plan = planner.plan_double_voting_proof(proof.clone());

    assert!(plan.should_submit);
    assert!(planner.mark_double_voting_proof_submission(plan.proof_hash));
    assert!(!planner.mark_submitted(plan.proof_hash));
    assert_eq!(
        planner.plan_double_voting_proof(proof).status,
        DoubleVotingProofPlanStatus::DuplicateProof
    );
    assert!(!planner.mark_double_voting_proof_submission(plan.proof_hash));
}

#[test]
fn submitted_cache_evicts_oldest_entries_by_delete_step() {
    let mut planner = SlashingProofPlanner::new(true, 0, 3, 2).unwrap();
    let hashes = [hash(1), hash(2), hash(3), hash(4)];

    for proof_hash in hashes {
        assert!(planner.mark_double_voting_proof_submission(proof_hash));
    }

    assert!(!planner.submitted_proofs.contains(&hash(1)));
    assert!(!planner.submitted_proofs.contains(&hash(2)));
    assert!(planner.submitted_proofs.contains(&hash(3)));
    assert!(planner.submitted_proofs.contains(&hash(4)));
}

#[test]
fn mirrors_legacy_abi_padding_for_full_words() {
    let planner = SlashingProofPlanner::new(true, 0, 1000, 100).unwrap();
    let mut proof = input(1, 2);
    proof.vote_a_rlp = vec![0x55; WORD_SIZE];
    proof.vote_b_rlp = vec![0xaa; WORD_SIZE];

    let plan = planner.plan_double_voting_proof(proof);

    assert!(plan.should_submit);
    assert_eq!(
        plan.call_data,
        hex_bytes(concat!(
            "fac7c94a",
            "0000000000000000000000000000000000000000000000000000000000000040",
            "00000000000000000000000000000000000000000000000000000000000000a0",
            "0000000000000000000000000000000000000000000000000000000000000020",
            "5555555555555555555555555555555555555555555555555555555555555555",
            "0000000000000000000000000000000000000000000000000000000000000000",
            "0000000000000000000000000000000000000000000000000000000000000020",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "0000000000000000000000000000000000000000000000000000000000000000"
        ))
    );
    assert_eq!(
        plan.call_data.len(),
        4 + 2 * WORD_SIZE + (WORD_SIZE + WORD_SIZE + WORD_SIZE) * 2
    );
}

#[test]
fn service_caches_duplicates_across_sequential_clones() {
    let service = SlashingProofService::new(true, 0, 1000, 100).unwrap();
    let service_a = service.clone();
    let service_b = service.clone();

    let first = service_a
        .plan_double_voting_proof(input(0x11, 0x22))
        .unwrap();
    assert!(first.should_submit);
    assert_eq!(first.status, DoubleVotingProofPlanStatus::Planned);

    let first_report = service_b
        .report_double_voting_proof_submission(first.proof_hash, true)
        .unwrap();
    assert_eq!(
        first_report.status,
        DoubleVotingProofSubmissionStatus::Accepted
    );
    assert!(first_report.submitted);

    let duplicate_report = service_a
        .report_double_voting_proof_submission(first.proof_hash, true)
        .unwrap();
    assert_eq!(
        duplicate_report.status,
        DoubleVotingProofSubmissionStatus::DuplicateProof
    );
    assert!(!duplicate_report.submitted);
    assert!(!duplicate_report.mark_inserted);

    let duplicate = service.plan_double_voting_proof(input(0x11, 0x22)).unwrap();
    assert_eq!(
        duplicate.status,
        DoubleVotingProofPlanStatus::DuplicateProof
    );
}

#[test]
fn service_constructor_propagates_disabled_magnolia_and_cache_config() {
    let disabled = SlashingProofService::new(false, 99, 2, 1).unwrap();
    let disabled_plan = disabled
        .plan_double_voting_proof(input(0x11, 0x22))
        .unwrap();
    assert_eq!(disabled_plan.status, DoubleVotingProofPlanStatus::Disabled);

    let bounded = SlashingProofService::new(true, 10, 2, 1).unwrap();
    let mut before_activation = input(0x11, 0x22);
    before_activation.vote_a_period = 9;
    before_activation.vote_b_period = 9;
    assert_eq!(
        bounded
            .plan_double_voting_proof(before_activation)
            .unwrap()
            .status,
        DoubleVotingProofPlanStatus::BeforeMagnoliaActivation
    );

    let mut a = input(0x11, 0x22);
    a.vote_a_period = 10;
    a.vote_b_period = 10;
    let mut b = input(0x33, 0x44);
    b.vote_a_period = 11;
    b.vote_b_period = 11;
    let mut c = input(0x55, 0x66);
    c.vote_a_period = 12;
    c.vote_b_period = 12;

    let a_plan = bounded.plan_double_voting_proof(a).unwrap();
    let b_plan = bounded.plan_double_voting_proof(b).unwrap();
    let c_plan = bounded.plan_double_voting_proof(c).unwrap();

    assert!(
        bounded
            .report_double_voting_proof_submission(a_plan.proof_hash, true)
            .unwrap()
            .submitted
    );
    assert!(
        bounded
            .report_double_voting_proof_submission(b_plan.proof_hash, true)
            .unwrap()
            .submitted
    );
    assert!(
        bounded
            .report_double_voting_proof_submission(c_plan.proof_hash, true)
            .unwrap()
            .submitted
    );

    let replay = bounded.plan_double_voting_proof(input(0x11, 0x22)).unwrap();
    assert_eq!(replay.status, DoubleVotingProofPlanStatus::Planned);
}
