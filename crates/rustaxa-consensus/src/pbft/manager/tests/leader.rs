//! Checks candidate ranking and validation commands.

use super::*;

#[test]
fn leader_selection_prefers_lowest_ranked_non_null_candidate() {
    let mut high_rank = leader_candidate(1, 1, PbftManagerLeaderCandidateStatus::Ready, 9);
    high_rank.weight = 2;
    let low_rank = leader_candidate(2, 2, PbftManagerLeaderCandidateStatus::Ready, 10);
    let null_anchor = leader_candidate(3, 3, PbftManagerLeaderCandidateStatus::Ready, 0);

    let plan =
        plan_pbft_manager_leader_selection(vec![high_rank.clone(), low_rank.clone(), null_anchor]);
    assert_eq!(plan.status, PbftManagerLeaderSelectionStatus::Selected);
    assert!(plan.selected);
    assert!(!plan.selected_from_null_anchor);

    let high_rank_hash = pbft_manager_proposal_rank_hash(
        high_rank.credential,
        high_rank.voter_public_key,
        high_rank.weight,
    )
    .unwrap();
    let low_rank_hash =
        pbft_manager_proposal_rank_hash(low_rank.credential, low_rank.voter_public_key, 1).unwrap();
    let expected = if high_rank_hash < low_rank_hash {
        high_rank
    } else {
        low_rank
    };
    assert_eq!(plan.selected_vote_hash, expected.vote_hash);
    assert_eq!(plan.selected_block_hash, expected.block_hash);
}

#[test]
fn leader_selection_uses_null_anchor_only_as_fallback() {
    let invalid = leader_candidate(
        1,
        1,
        PbftManagerLeaderCandidateStatus::BlockMissingOrInvalid,
        8,
    );
    let in_chain = leader_candidate(2, 2, PbftManagerLeaderCandidateStatus::BlockInChain, 9);
    let null_anchor = leader_candidate(3, 3, PbftManagerLeaderCandidateStatus::Ready, 0);

    let plan = plan_pbft_manager_leader_selection(vec![invalid, null_anchor.clone(), in_chain]);
    assert_eq!(plan.status, PbftManagerLeaderSelectionStatus::Selected);
    assert!(plan.selected_from_null_anchor);
    assert_eq!(plan.selected_vote_hash, null_anchor.vote_hash);
}

#[test]
fn leader_selection_keeps_last_duplicate_rank_candidate() {
    let first = leader_candidate(1, 1, PbftManagerLeaderCandidateStatus::Ready, 5);
    let mut second = leader_candidate(2, 2, PbftManagerLeaderCandidateStatus::Ready, 6);
    second.credential = first.credential;
    second.voter_public_key = first.voter_public_key;
    second.weight = first.weight;

    let plan = plan_pbft_manager_leader_selection(vec![first, second.clone()]);
    assert_eq!(plan.status, PbftManagerLeaderSelectionStatus::Selected);
    assert_eq!(plan.selected_vote_hash, second.vote_hash);
}

#[test]
fn leader_selection_rejects_unknown_status_and_skips_invalid_weight() {
    let unknown = leader_candidate(1, 1, PbftManagerLeaderCandidateStatus::Unknown, 1);
    let plan = plan_pbft_manager_leader_selection(vec![unknown]);
    assert_eq!(plan.status, PbftManagerLeaderSelectionStatus::InvalidFact);

    let zero_weight = leader_candidate(2, 2, PbftManagerLeaderCandidateStatus::Ready, 2);
    let plan = plan_pbft_manager_leader_selection(vec![PbftManagerLeaderCandidateFact {
        weight: 0,
        ..zero_weight
    }]);
    assert_eq!(
        plan.status,
        PbftManagerLeaderSelectionStatus::NoEligibleCandidate
    );
}

#[test]
fn leader_candidate_planner_derives_statuses_and_mark_valid_commands() {
    let invalid_weight = leader_candidate_input(1, 1);
    let in_chain = PbftManagerLeaderCandidateInputFact {
        block_in_chain: true,
        ..leader_candidate_input(2, 2)
    };
    let missing = PbftManagerLeaderCandidateInputFact {
        proposed_block_found: false,
        ..leader_candidate_input(3, 3)
    };
    let valid = PbftManagerLeaderCandidateInputFact {
        block_validation_status: PbftManagerLeaderBlockValidationStatus::Validated,
        pivot_hash: H256::from([9; 32]),
        ..leader_candidate_input(4, 4)
    };
    let mut invalid_weight = invalid_weight;
    invalid_weight.weight_found = false;

    let plan = plan_pbft_manager_leader_candidates(vec![invalid_weight, in_chain, missing, valid]);

    assert_eq!(plan.status, PbftManagerLeaderSelectionStatus::Selected);
    assert!(plan.selected);
    assert_eq!(plan.selected_vote_hash, H256::from([4; 32]));
    assert_eq!(plan.selected_block_hash, H256::from([4; 32]));
    assert_eq!(
        plan.valid_blocks,
        vec![PbftManagerLeaderValidBlockCommand {
            period: 7,
            block_hash: H256::from([4; 32]),
        }]
    );
}

#[test]
fn leader_candidate_planner_keeps_already_valid_blocks_out_of_mark_commands() {
    let fallback = PbftManagerLeaderCandidateInputFact {
        block_validation_status: PbftManagerLeaderBlockValidationStatus::AlreadyValid,
        pivot_hash: H256::zero(),
        ..leader_candidate_input(1, 1)
    };
    let selected = PbftManagerLeaderCandidateInputFact {
        block_validation_status: PbftManagerLeaderBlockValidationStatus::AlreadyValid,
        pivot_hash: H256::from([8; 32]),
        ..leader_candidate_input(2, 2)
    };

    let plan = plan_pbft_manager_leader_candidates(vec![fallback, selected]);

    assert_eq!(plan.status, PbftManagerLeaderSelectionStatus::Selected);
    assert!(!plan.selected_from_null_anchor);
    assert!(plan.valid_blocks.is_empty());
    assert_eq!(plan.selected_block_hash, H256::from([2; 32]));
}

#[test]
fn leader_candidate_planner_rejects_unknown_validation_status() {
    let plan = plan_pbft_manager_leader_candidates(vec![PbftManagerLeaderCandidateInputFact {
        block_validation_status: PbftManagerLeaderBlockValidationStatus::Unknown,
        ..leader_candidate_input(1, 1)
    }]);

    assert_eq!(plan.status, PbftManagerLeaderSelectionStatus::InvalidFact);
    assert_eq!(
        plan.error_code,
        "PBFT_MANAGER_LEADER_UNKNOWN_BLOCK_VALIDATION_STATUS"
    );
}

fn leader_candidate(
    id: u8,
    block: u8,
    status: PbftManagerLeaderCandidateStatus,
    pivot: u8,
) -> PbftManagerLeaderCandidateFact {
    PbftManagerLeaderCandidateFact {
        vote_hash: H256::from([id; 32]),
        block_hash: H256::from([block; 32]),
        period: 7,
        credential: [id; 64],
        voter_public_key: [id.wrapping_add(11); 64],
        weight: 1,
        status,
        pivot_hash: H256::from([pivot; 32]),
    }
}

fn leader_candidate_input(id: u8, block: u8) -> PbftManagerLeaderCandidateInputFact {
    PbftManagerLeaderCandidateInputFact {
        vote_hash: H256::from([id; 32]),
        block_hash: H256::from([block; 32]),
        period: 7,
        credential: [id; 64],
        voter_public_key: [id.wrapping_add(11); 64],
        weight_found: true,
        weight: 1,
        block_in_chain: false,
        proposed_block_found: true,
        block_validation_status: PbftManagerLeaderBlockValidationStatus::Validated,
        pivot_hash: H256::from([block.wrapping_add(20); 32]),
    }
}
