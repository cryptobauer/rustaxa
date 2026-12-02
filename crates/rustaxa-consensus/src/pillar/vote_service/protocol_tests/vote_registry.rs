//! Checks duplicate detection, weight, threshold and expiration policy.

use super::*;

#[test]
fn insert_vote_accepts_votes_and_tracks_weight() {
    let mut votes = create_pillar_votes_index();
    assert!(votes.0.initialize_period_data(10, 10));

    let first = vote(10, 11, 1, 0xAA, 4);
    let second = vote(10, 11, 2, 0xAB, 6);

    let first_outcome = votes
        .0
        .add_verified_vote(payload_to_vote(first).unwrap())
        .unwrap();
    let second_outcome = votes
        .0
        .add_verified_vote(payload_to_vote(second).unwrap())
        .unwrap();

    assert!(first_outcome.accepted);
    assert!(!first_outcome.duplicate);
    assert_eq!(first_outcome.block_weight, 4);
    assert!(second_outcome.accepted);
    assert!(!second_outcome.duplicate);
    assert_eq!(second_outcome.block_weight, 10);
}

#[test]
fn duplicate_vote_hash_is_rejected_for_weight_recount_and_kept_unique() {
    let mut votes = create_pillar_votes_index();
    assert!(votes.0.initialize_period_data(11, 1));

    let first = vote(11, 12, 1, 0xAC, 6);
    votes
        .0
        .add_verified_vote(payload_to_vote(clone_payload(&first)).unwrap())
        .unwrap();
    let duplicate = votes
        .0
        .add_verified_vote(payload_to_vote(clone_payload(&first)).unwrap())
        .unwrap();

    assert!(duplicate.accepted);
    assert!(duplicate.duplicate);
    assert!(duplicate.conflicting_vote_hash.is_none());
    assert_eq!(duplicate.block_weight, 6);

    let lookup = votes.pillar_votes_get_verified_vote_payloads(11, &first.block_hash, false);
    assert_eq!(lookup.votes.len(), 1);
    assert_eq!(lookup.votes[0].vote_hash, first.vote_hash);
}

#[test]
fn unique_vote_rejects_conflicting_voter() {
    let mut votes = create_pillar_votes_index();
    assert!(votes.0.initialize_period_data(12, 1));

    let first = vote(12, 13, 1, 0xB0, 5);
    let conflict = vote(12, 14, 1, 0xB1, 5);

    let inserted = votes
        .0
        .add_verified_vote(payload_to_vote(first).unwrap())
        .unwrap();
    assert!(inserted.accepted);

    assert!(!votes.0.is_unique_vote(&payload_to_vote(conflict).unwrap()));
}

#[test]
fn vote_exists_and_period_initialized_mirror_registry_state() {
    let mut votes = create_pillar_votes_index();
    let first = vote(12, 13, 1, 0xAF, 5);

    assert!(!votes.0.period_data_initialized(12));
    votes.0.initialize_period_data(12, 1);
    assert!(votes.0.period_data_initialized(12));
    assert!(
        !votes
            .0
            .vote_exists(&payload_to_vote(clone_payload(&first)).unwrap())
    );

    votes
        .0
        .add_verified_vote(payload_to_vote(clone_payload(&first)).unwrap())
        .unwrap();
    assert!(votes.0.vote_exists(&payload_to_vote(first).unwrap()));
}

#[test]
fn above_threshold_lookup_selects_minimum_prefix_when_met() {
    let mut votes = create_pillar_votes_index();
    assert!(votes.0.initialize_period_data(13, 7));

    let low = vote(13, 15, 1, 0xC0, 1);
    let mid = vote(13, 15, 2, 0xC1, 3);
    let high = vote(13, 15, 3, 0xC2, 4);
    votes
        .0
        .add_verified_vote(payload_to_vote(low).unwrap())
        .unwrap();
    votes
        .0
        .add_verified_vote(payload_to_vote(clone_payload(&mid)).unwrap())
        .unwrap();
    votes
        .0
        .add_verified_vote(payload_to_vote(clone_payload(&high)).unwrap())
        .unwrap();

    let payload_lookup = votes.pillar_votes_get_verified_vote_payloads(13, &high.block_hash, true);
    assert!(payload_lookup.threshold_met);
    assert_eq!(payload_lookup.block_weight, 8);
    assert_eq!(payload_lookup.selected_weight, 7);
    assert_eq!(payload_lookup.votes.len(), 2);
    assert_eq!(payload_lookup.votes[0].vote_hash, high.vote_hash);
    assert_eq!(payload_lookup.votes[0].weight, 4);
    assert_eq!(payload_lookup.votes[0].vote_rlp, high.vote_rlp);
    assert_eq!(payload_lookup.votes[1].vote_hash, mid.vote_hash);
    assert_eq!(payload_lookup.votes[1].weight, 3);
    assert_eq!(payload_lookup.votes[1].vote_rlp, mid.vote_rlp);
}

#[test]
fn above_threshold_lookup_returns_empty_until_threshold() {
    let mut votes = create_pillar_votes_index();
    assert!(votes.0.initialize_period_data(14, 10));

    let first = vote(14, 16, 1, 0xD0, 4);
    let second = vote(14, 16, 2, 0xD1, 5);
    votes
        .0
        .add_verified_vote(payload_to_vote(clone_payload(&first)).unwrap())
        .unwrap();
    votes
        .0
        .add_verified_vote(payload_to_vote(clone_payload(&second)).unwrap())
        .unwrap();

    let lookup = votes.pillar_votes_get_verified_vote_payloads(14, &first.block_hash, true);
    assert!(!lookup.threshold_met);
    assert_eq!(lookup.block_weight, 9);
    assert_eq!(lookup.selected_weight, 0);
    assert!(lookup.votes.is_empty());
}

#[test]
fn cleanup_votes_removes_only_stale_periods() {
    let mut votes = create_pillar_votes_index();
    for period in 20..23 {
        assert!(votes.0.initialize_period_data(period, 1));
        votes
            .0
            .add_verified_vote(
                payload_to_vote(vote(
                    period,
                    20,
                    period,
                    (period as u8).wrapping_add(0x10),
                    1,
                ))
                .unwrap(),
            )
            .unwrap();
    }

    votes.pillar_votes_cleanup_votes_by_period(22);

    assert!(
        votes
            .0
            .add_verified_vote(payload_to_vote(vote(20, 20, 30, 0xE0, 1)).unwrap())
            .is_err()
    );
    assert!(
        !votes
            .0
            .is_unique_vote(&payload_to_vote(vote(22, 20, 22, 0xE2, 1)).unwrap())
    );
    assert!(
        votes
            .0
            .is_unique_vote(&payload_to_vote(vote(22, 20, 23, 0xE3, 1)).unwrap())
    );
    let retained = votes.pillar_votes_get_verified_vote_payloads(
        22,
        &vote(22, 20, 22, 0xE2, 1).block_hash,
        false,
    );
    assert_eq!(retained.votes.len(), 1);
    assert_eq!(retained.votes[0].weight, 1);
}
