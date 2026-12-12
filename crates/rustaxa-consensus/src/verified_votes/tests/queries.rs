//! Checks deterministic snapshots and cleanup across rounds and periods.

use super::*;

#[test]
fn network_t_plus_one_step_and_cleanup_follow_round_and_period_boundaries() {
    let mut verified = VerifiedVotes::new();

    assert!(!verified.set_network_t_plus_one_step(9, 1, 7));
    assert_eq!(verified.network_t_plus_one_step(9, 1), None);

    verified
        .insert_voted_value(vote(1, 5, 1, 9, 1, 3, PbftVoteType::Cert, 1))
        .unwrap();
    assert!(verified.set_network_t_plus_one_step(9, 1, 7));
    assert_eq!(verified.network_t_plus_one_step(9, 1), Some(7));

    verified
        .insert_voted_value(vote(2, 6, 2, 10, 1, 3, PbftVoteType::Cert, 1))
        .unwrap();
    verified.cleanup_votes_by_period(10);

    assert_eq!(verified.network_t_plus_one_step(9, 1), None);
    assert_eq!(verified.network_t_plus_one_step(10, 1), Some(0));
}

#[test]
fn snapshots_are_deterministic() {
    let mut verified = VerifiedVotes::new();
    verified
        .insert_voted_value(vote(10, 100, 1, 3, 2, 5, PbftVoteType::Next, 1))
        .unwrap();
    verified
        .insert_voted_value(vote(9, 100, 2, 3, 2, 5, PbftVoteType::Next, 1))
        .unwrap();
    verified
        .insert_voted_value(vote(20, 200, 3, 2, 1, 3, PbftVoteType::Cert, 1))
        .unwrap();

    let votes = verified.snapshot_votes();
    let hashes: Vec<H256> = votes.into_iter().map(|v| v.vote_hash).collect();
    assert_eq!(hashes, vec![h256(20), h256(9), h256(10)]);

    verified.insert_two_t_plus_one_voted_block(
        2,
        1,
        TwoTPlusOneVotedBlockType::CertVotedBlock,
        h256(200),
        3,
    );
    verified.insert_two_t_plus_one_voted_block(
        3,
        2,
        TwoTPlusOneVotedBlockType::NextVotedBlock,
        h256(100),
        5,
    );

    let snapshot = verified.snapshot_two_t_plus_one();
    assert_eq!(snapshot.len(), 2);
    assert_eq!(snapshot[0].period, 2);
    assert_eq!(snapshot[0].round, 1);
    assert_eq!(snapshot[1].period, 3);
    assert_eq!(snapshot[1].round, 2);
}

#[test]
fn get_step_votes_returns_deterministic_bucket_snapshot() {
    let mut verified = VerifiedVotes::new();

    let first = vote(10, 77, 1, 1, 1, 5, PbftVoteType::Cert, 1);
    let second = vote(11, 77, 2, 1, 1, 5, PbftVoteType::Cert, 2);
    let third = vote(12, 88, 3, 1, 1, 5, PbftVoteType::Cert, 3);

    verified.insert_voted_value(first).unwrap();
    verified.insert_voted_value(second).unwrap();
    verified.insert_voted_value(third).unwrap();

    let step_votes = verified.get_step_votes(1, 1, 5).expect("step should exist");

    assert_eq!(step_votes.len(), 2);
    assert_eq!(step_votes[0].block_hash, h256(77));
    assert_eq!(step_votes[0].total_weight, 3);
    assert_eq!(step_votes[0].vote_hashes, vec![h256(10), h256(11)]);
    assert_eq!(step_votes[1].block_hash, h256(88));
    assert_eq!(step_votes[1].total_weight, 3);
    assert_eq!(step_votes[1].vote_hashes, vec![h256(12)]);
}
