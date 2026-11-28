use super::*;

#[test]
fn unique_voter_allows_odd_step_next_vote_pair_null_and_non_null() {
    let mut verified = VerifiedVotes::new();
    let first = vote(1, 0, 42, 7, 3, 5, PbftVoteType::Next, 1);
    let second = vote(2, 99, 42, 7, 3, 5, PbftVoteType::Next, 1);
    let third = vote(3, 100, 42, 7, 3, 5, PbftVoteType::Next, 1);

    let first_outcome = verified.insert_unique_voter(&first);
    assert!(first_outcome.accepted);
    assert!(!first_outcome.used_secondary_slot);

    let second_outcome = verified.insert_unique_voter(&second);
    assert!(second_outcome.accepted);
    assert!(second_outcome.used_secondary_slot);

    let third_check = verified.check_unique_voter(&third);
    assert!(!third_check.is_unique);
    assert_eq!(third_check.conflicting_vote_hash, Some(second.vote_hash));

    let third_outcome = verified.insert_unique_voter(&third);
    assert!(!third_outcome.accepted);
    assert_eq!(third_outcome.conflicting_vote_hash, Some(second.vote_hash));
}

#[test]
fn unique_voter_rejects_second_next_vote_on_even_step() {
    let mut verified = VerifiedVotes::new();
    let first = vote(1, 0, 42, 7, 3, 4, PbftVoteType::Next, 1);
    let second = vote(2, 99, 42, 7, 3, 4, PbftVoteType::Next, 1);

    assert!(verified.insert_unique_voter(&first).accepted);
    let second_outcome = verified.insert_unique_voter(&second);
    assert!(!second_outcome.accepted);
    assert_eq!(second_outcome.conflicting_vote_hash, Some(first.vote_hash));
}

#[test]
fn voted_value_accumulates_weight_and_is_idempotent_by_vote_hash() {
    let mut verified = VerifiedVotes::new();
    let first = vote(1, 9, 11, 2, 1, 3, PbftVoteType::Cert, 2);
    let second = vote(2, 9, 12, 2, 1, 3, PbftVoteType::Cert, 3);

    let first_outcome = verified.insert_voted_value(first.clone()).unwrap();
    assert!(first_outcome.inserted);
    assert_eq!(first_outcome.total_weight, 2);
    assert_eq!(first_outcome.votes_count, 1);

    let second_outcome = verified.insert_voted_value(second.clone()).unwrap();
    assert!(second_outcome.inserted);
    assert_eq!(second_outcome.total_weight, 5);
    assert_eq!(second_outcome.votes_count, 2);

    let duplicate = verified.insert_voted_value(second).unwrap();
    assert!(!duplicate.inserted);
    assert_eq!(duplicate.total_weight, 5);
    assert_eq!(duplicate.votes_count, 2);

    assert!(verified.vote_in_verified_map(2, 1, 3, h256(9), h256(1)));
    assert!(verified.vote_in_verified_map(2, 1, 3, h256(9), h256(2)));
    assert!(!verified.vote_in_verified_map(2, 1, 3, h256(9), h256(3)));
}

#[test]
fn atomic_insert_preserves_odd_step_next_dual_vote_and_conflict_hash() {
    let mut verified = VerifiedVotes::new();
    let first = vote(1, 0, 42, 7, 3, 5, PbftVoteType::Next, 2);
    let second = vote(2, 99, 42, 7, 3, 5, PbftVoteType::Next, 3);
    let third = vote(3, 100, 42, 7, 3, 5, PbftVoteType::Next, 1);

    let first_outcome = verified.insert_vote_atomic(first.clone()).unwrap();
    assert!(first_outcome.inserted);
    assert_eq!(first_outcome.total_weight, 2);
    assert_eq!(first_outcome.votes_count, 1);
    assert_eq!(first_outcome.conflicting_vote_hash, None);

    let second_outcome = verified.insert_vote_atomic(second.clone()).unwrap();
    assert!(second_outcome.inserted);
    assert_eq!(second_outcome.total_weight, 3);
    assert_eq!(second_outcome.votes_count, 1);
    assert!(second_outcome.used_secondary_slot);
    assert_eq!(second_outcome.conflicting_vote_hash, None);

    let third_outcome = verified.insert_vote_atomic(third).unwrap();
    assert!(!third_outcome.inserted);
    assert_eq!(third_outcome.conflicting_vote_hash, Some(second.vote_hash));
}

#[test]
fn atomic_insert_rolls_back_unique_voter_on_weight_overflow() {
    let mut verified = VerifiedVotes::new();
    let first = vote(10, 88, 11, 9, 4, 3, PbftVoteType::Cert, u64::MAX);
    let second = vote(11, 88, 12, 9, 4, 3, PbftVoteType::Cert, 1);
    let probe = vote(12, 77, 12, 9, 4, 3, PbftVoteType::Cert, 1);

    let first_outcome = verified.insert_vote_atomic(first).unwrap();
    assert!(first_outcome.inserted);

    let err = verified.insert_vote_atomic(second).unwrap_err();
    assert!(
        err.to_string()
            .contains("vote weight overflow for period 9, round 4, step 3")
    );

    let check_after_rollback = verified.check_unique_voter(&probe);
    assert!(check_after_rollback.is_unique);
}
