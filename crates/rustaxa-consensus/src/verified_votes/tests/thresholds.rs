//! Checks which vote first establishes each threshold mapping.

use super::*;

#[test]
fn two_t_plus_one_lookup_returns_mapped_votes_for_step_and_block() {
    let mut verified = VerifiedVotes::new();
    let first = vote(1, 55, 10, 4, 2, 3, PbftVoteType::Cert, 2);
    let second = vote(2, 55, 11, 4, 2, 3, PbftVoteType::Cert, 3);

    verified.insert_voted_value(first.clone()).unwrap();
    verified.insert_voted_value(second.clone()).unwrap();

    let insert_outcome = verified.insert_two_t_plus_one_voted_block(
        4,
        2,
        TwoTPlusOneVotedBlockType::CertVotedBlock,
        h256(55),
        3,
    );
    assert!(insert_outcome.round_found);
    assert!(insert_outcome.inserted);

    let mapped = verified
        .get_two_t_plus_one_voted_block(4, 2, TwoTPlusOneVotedBlockType::CertVotedBlock)
        .unwrap();
    assert_eq!(mapped.hash, h256(55));
    assert_eq!(mapped.step, 3);

    let votes = verified.get_two_t_plus_one_voted_block_vote_hashes(
        4,
        2,
        TwoTPlusOneVotedBlockType::CertVotedBlock,
    );
    assert_eq!(votes, vec![h256(1), h256(2)]);
}

#[test]
fn two_t_plus_one_insert_is_first_writer_wins_and_reports_existing_mapping() {
    let mut verified = VerifiedVotes::new();

    verified
        .insert_voted_value(vote(1, 111, 10, 8, 4, 3, PbftVoteType::Cert, 1))
        .unwrap();
    verified
        .insert_voted_value(vote(2, 222, 11, 8, 4, 7, PbftVoteType::Cert, 1))
        .unwrap();

    let first_insert = verified.insert_two_t_plus_one_voted_block(
        8,
        4,
        TwoTPlusOneVotedBlockType::CertVotedBlock,
        h256(111),
        3,
    );
    assert!(first_insert.round_found);
    assert!(first_insert.inserted);

    let second_insert = verified.insert_two_t_plus_one_voted_block(
        8,
        4,
        TwoTPlusOneVotedBlockType::CertVotedBlock,
        h256(222),
        7,
    );
    assert!(second_insert.round_found);
    assert!(!second_insert.inserted);

    let mapped = verified
        .get_two_t_plus_one_voted_block(8, 4, TwoTPlusOneVotedBlockType::CertVotedBlock)
        .unwrap();
    assert_eq!(mapped.hash, h256(111));
    assert_eq!(mapped.step, 3);
}

#[test]
fn two_t_plus_one_insert_reports_missing_round_without_side_effects() {
    let mut verified = VerifiedVotes::new();

    let outcome = verified.insert_two_t_plus_one_voted_block(
        99,
        1,
        TwoTPlusOneVotedBlockType::SoftVotedBlock,
        h256(55),
        5,
    );
    assert!(!outcome.round_found);
    assert!(!outcome.inserted);
    assert_eq!(
        verified.get_two_t_plus_one_voted_block(99, 1, TwoTPlusOneVotedBlockType::SoftVotedBlock),
        None
    );
}

#[test]
fn threshold_decision_next_vote_updates_t_plus_one_and_inserts_next_marker() {
    let mut verified = VerifiedVotes::new();
    let next_vote = vote(1, 77, 10, 5, 2, 9, PbftVoteType::Next, 1);
    verified.insert_voted_value(next_vote.clone()).unwrap();

    let outcome = verified.apply_threshold_decision(&next_vote, 5, 5).unwrap();

    assert!(outcome.t_plus_one_reached);
    assert!(outcome.network_t_plus_one_step_updated);
    assert!(outcome.two_t_plus_one_reached);
    assert_eq!(
        outcome.two_t_plus_one_kind,
        Some(TwoTPlusOneVotedBlockType::NextVotedBlock)
    );
    assert_eq!(
        outcome.two_t_plus_one_insert_outcome,
        Some(TwoTPlusOneInsertOutcome {
            round_found: true,
            inserted: true
        })
    );
    assert_eq!(verified.network_t_plus_one_step(5, 2), Some(9));
    assert_eq!(
        verified.get_two_t_plus_one_voted_block(5, 2, TwoTPlusOneVotedBlockType::NextVotedBlock),
        Some(VotedBlock {
            hash: h256(77),
            step: 9
        })
    );
}

#[test]
fn threshold_decision_non_next_vote_skips_t_plus_one_and_sets_two_t_plus_one() {
    let mut verified = VerifiedVotes::new();
    let cert_vote = vote(2, 91, 11, 6, 3, 8, PbftVoteType::Cert, 1);
    verified.insert_voted_value(cert_vote.clone()).unwrap();

    let outcome = verified.apply_threshold_decision(&cert_vote, 7, 7).unwrap();

    assert!(!outcome.t_plus_one_reached);
    assert!(!outcome.network_t_plus_one_step_updated);
    assert!(outcome.two_t_plus_one_reached);
    assert_eq!(
        outcome.two_t_plus_one_kind,
        Some(TwoTPlusOneVotedBlockType::CertVotedBlock)
    );
    assert_eq!(
        outcome.two_t_plus_one_insert_outcome,
        Some(TwoTPlusOneInsertOutcome {
            round_found: true,
            inserted: true
        })
    );
    assert_eq!(verified.network_t_plus_one_step(6, 3), Some(0));
}

#[test]
fn threshold_decision_below_two_t_plus_one_only_applies_t_plus_one_for_next_votes() {
    let mut verified = VerifiedVotes::new();
    let next_vote = vote(3, 101, 12, 7, 4, 6, PbftVoteType::Next, 1);
    verified.insert_voted_value(next_vote.clone()).unwrap();

    let outcome = verified.apply_threshold_decision(&next_vote, 4, 7).unwrap();

    assert!(outcome.t_plus_one_reached);
    assert!(outcome.network_t_plus_one_step_updated);
    assert!(!outcome.two_t_plus_one_reached);
    assert_eq!(outcome.two_t_plus_one_kind, None);
    assert_eq!(outcome.two_t_plus_one_insert_outcome, None);
    assert_eq!(
        verified.get_two_t_plus_one_voted_block(7, 4, TwoTPlusOneVotedBlockType::NextVotedBlock),
        None
    );
}

#[test]
fn threshold_decision_preserves_existing_markers_when_already_set() {
    let mut verified = VerifiedVotes::new();
    let existing_vote = vote(4, 202, 21, 8, 5, 10, PbftVoteType::Next, 1);
    let candidate_vote = vote(5, 202, 22, 8, 5, 8, PbftVoteType::Next, 1);
    verified.insert_voted_value(existing_vote.clone()).unwrap();
    verified.insert_voted_value(candidate_vote.clone()).unwrap();

    assert!(verified.set_network_t_plus_one_step(8, 5, 10));
    let inserted = verified.insert_two_t_plus_one_voted_block(
        8,
        5,
        TwoTPlusOneVotedBlockType::NextVotedBlock,
        existing_vote.block_hash,
        existing_vote.step,
    );
    assert!(inserted.round_found);
    assert!(inserted.inserted);

    let outcome = verified
        .apply_threshold_decision(&candidate_vote, 5, 5)
        .unwrap();

    assert!(outcome.t_plus_one_reached);
    assert!(!outcome.network_t_plus_one_step_updated);
    assert!(outcome.two_t_plus_one_reached);
    assert_eq!(
        outcome.two_t_plus_one_insert_outcome,
        Some(TwoTPlusOneInsertOutcome {
            round_found: true,
            inserted: false
        })
    );
    assert_eq!(verified.network_t_plus_one_step(8, 5), Some(10));
    assert_eq!(
        verified.get_two_t_plus_one_voted_block(8, 5, TwoTPlusOneVotedBlockType::NextVotedBlock),
        Some(VotedBlock {
            hash: h256(202),
            step: 10
        })
    );
}

#[test]
fn threshold_decision_reports_missing_round_without_state_changes() {
    let mut verified = VerifiedVotes::new();
    let next_vote = vote(6, 303, 31, 9, 6, 3, PbftVoteType::Next, 1);

    let outcome = verified.apply_threshold_decision(&next_vote, 5, 5).unwrap();

    assert!(outcome.t_plus_one_reached);
    assert!(!outcome.network_t_plus_one_step_updated);
    assert!(outcome.two_t_plus_one_reached);
    assert_eq!(
        outcome.two_t_plus_one_kind,
        Some(TwoTPlusOneVotedBlockType::NextVotedBlock)
    );
    assert_eq!(
        outcome.two_t_plus_one_insert_outcome,
        Some(TwoTPlusOneInsertOutcome {
            round_found: false,
            inserted: false
        })
    );
    assert_eq!(verified.network_t_plus_one_step(9, 6), None);
}

#[test]
fn determine_new_round_prefers_next_block_over_next_null() {
    let mut verified = VerifiedVotes::new();
    verified
        .insert_voted_value(vote(1, 11, 101, 5, 3, 4, PbftVoteType::Next, 1))
        .unwrap();
    verified
        .insert_voted_value(vote(2, 0, 102, 5, 3, 5, PbftVoteType::Next, 1))
        .unwrap();
    assert!(
        verified
            .insert_two_t_plus_one_voted_block(
                5,
                3,
                TwoTPlusOneVotedBlockType::NextVotedBlock,
                h256(11),
                4
            )
            .inserted
    );
    assert!(
        verified
            .insert_two_t_plus_one_voted_block(
                5,
                3,
                TwoTPlusOneVotedBlockType::NextVotedNullBlock,
                h256(0),
                5
            )
            .inserted
    );

    let decision = verified.determine_new_round(5, 3).unwrap();
    assert_eq!(decision.new_round, 4);
    assert_eq!(decision.source_round, 3);
    assert_eq!(
        decision.source_kind,
        TwoTPlusOneVotedBlockType::NextVotedBlock
    );
    assert_eq!(decision.block_hash, h256(11));
    assert_eq!(decision.step, 4);
}

#[test]
fn determine_new_round_ignores_rounds_below_current() {
    let mut verified = VerifiedVotes::new();
    verified
        .insert_voted_value(vote(1, 21, 201, 7, 2, 4, PbftVoteType::Next, 1))
        .unwrap();
    assert!(
        verified
            .insert_two_t_plus_one_voted_block(
                7,
                2,
                TwoTPlusOneVotedBlockType::NextVotedBlock,
                h256(21),
                4
            )
            .inserted
    );

    assert!(verified.determine_new_round(7, 3).is_none());
}

#[test]
fn add_verified_vote_can_apply_threshold_decisions() {
    let mut verified = VerifiedVotes::new();

    let soft_a = vote(1, 44, 1, 2, 1, 2, PbftVoteType::Next, 2);
    let soft_b = vote(2, 44, 2, 2, 1, 2, PbftVoteType::Next, 3);

    let below = verified
        .add_verified_vote(soft_a, Some(3))
        .expect("add should insert vote");
    assert!(below.inserted);
    assert!(below.threshold_decision.is_some());
    let below_decision = below.threshold_decision.expect("threshold decision");
    assert!(below_decision.t_plus_one_reached);
    assert!(!below_decision.two_t_plus_one_reached);

    let above = verified
        .add_verified_vote(soft_b, Some(5))
        .expect("add should insert vote and reach threshold");
    assert!(above.inserted);
    assert!(above.threshold_decision.is_some());
    let above_decision = above.threshold_decision.expect("threshold decision");
    assert!(above_decision.two_t_plus_one_reached);
    assert!(above_decision.two_t_plus_one_insert_outcome.is_some());
    assert_eq!(
        above_decision.two_t_plus_one_kind,
        Some(TwoTPlusOneVotedBlockType::NextVotedBlock)
    );
}
