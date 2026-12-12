//! Checks signer recovery, duplicate handling and threshold selection for pillar votes.

use super::*;
use k256::ecdsa::SigningKey;
use k256::ecdsa::signature::hazmat::PrehashSigner;

fn signed_vote(seed: u8, period: u64, block_hash: u64) -> (PillarVote, H160) {
    let signing_key = SigningKey::from_slice(&[seed; 32]).unwrap();
    let mut vote = PillarVote {
        period,
        block_hash: H256::from_low_u64_be(block_hash),
        signature: [0u8; 65],
    };
    let unsigned_hash = vote.hash(false);
    let (signature, recovery_id) = signing_key.sign_prehash(unsigned_hash.as_bytes()).unwrap();
    let signature_bytes_fixed = signature.to_bytes();
    let mut signature_bytes = [0u8; 65];
    signature_bytes[..64].copy_from_slice(&signature_bytes_fixed);
    signature_bytes[64] = recovery_id.to_byte();
    vote.signature = signature_bytes;

    let voter = {
        let verifying_key = signing_key.verifying_key();
        let public_key = verifying_key.to_sec1_point(false);
        let public_key_hash = keccak256(&public_key.as_bytes()[1..]);
        H160::from_slice(&public_key_hash.as_bytes()[12..])
    };

    (vote, voter)
}

#[test]
fn inspect_pillar_vote_from_rlp_recovers_signer_and_vote_hash() {
    let (vote, expected_voter) = signed_vote(0x77, 1_337, 123_456_789);
    let vote_hash = vote.hash(true);

    let inspected = inspect_pillar_vote_from_rlp(&vote.encode_rlp()).unwrap();

    assert!(inspected.signature_valid);
    assert_eq!(inspected.period, 1_337);
    assert_eq!(inspected.block_hash, H256::from_low_u64_be(123_456_789));
    assert_eq!(inspected.vote_hash, vote_hash);
    assert_eq!(inspected.voter, expected_voter);
}

#[test]
fn inspect_pillar_vote_from_rlp_marks_invalid_signature_without_error() {
    let (mut vote, _) = signed_vote(0x66, 9, 999);
    vote.signature = [0u8; 65];

    let inspected = inspect_pillar_vote_from_rlp(&vote.encode_rlp()).unwrap();

    assert!(!inspected.signature_valid);
    assert_eq!(inspected.voter, H160::zero());
}

#[test]
fn inspect_pillar_vote_from_rlp_rejects_out_of_range_recovery_id() {
    let (mut vote, _) = signed_vote(0x67, 10, 1_000);
    vote.signature[64] = 4;

    let inspected = inspect_pillar_vote_from_rlp(&vote.encode_rlp()).unwrap();

    assert!(!inspected.signature_valid);
    assert_eq!(inspected.voter, H160::zero());
}

#[test]
fn inspect_pillar_vote_from_rlp_rejects_malformed_rlp() {
    assert!(inspect_pillar_vote_from_rlp(&[0x7f]).is_err());
}

fn fact(vote_hash: u64, period: u64, block: u64, voter: u64, weight: u64) -> PillarVoteFact {
    PillarVoteFact {
        vote_hash: H256::from_low_u64_be(vote_hash),
        period,
        block_hash: H256::from_low_u64_be(block),
        voter: H160::from_low_u64_be(voter),
        weight,
        prevalidated: true,
    }
}

#[test]
fn relevance_plan_accepts_first_block_plus_one_without_current_block() {
    let plan = plan_pillar_vote_relevance(PillarVoteRelevanceFact {
        vote_period: 11,
        vote_block_hash: H256::from_low_u64_be(333),
        current_pillar_block_period: None,
        current_pillar_block_hash: None,
        first_pillar_block_period: 10,
        pillar_blocks_interval: 10,
        vote_already_known: false,
    })
    .unwrap();

    assert!(plan.is_relevant);
    assert_eq!(plan.status, PillarVoteRelevanceStatus::Relevant,);
    assert_eq!(plan.status_code(), 0);
}

#[test]
fn relevance_plan_rejects_missing_current_block_unless_first_plus_one() {
    let plan = plan_pillar_vote_relevance(PillarVoteRelevanceFact {
        vote_period: 13,
        vote_block_hash: H256::from_low_u64_be(333),
        current_pillar_block_period: None,
        current_pillar_block_hash: None,
        first_pillar_block_period: 10,
        pillar_blocks_interval: 10,
        vote_already_known: false,
    })
    .unwrap();

    assert!(!plan.is_relevant);
    assert_eq!(
        plan.status,
        PillarVoteRelevanceStatus::MissingCurrentPillarBlock,
    );
}

#[test]
fn relevance_plan_rejects_next_period_mismatched_hash_when_current_known() {
    let plan = plan_pillar_vote_relevance(PillarVoteRelevanceFact {
        vote_period: 21,
        vote_block_hash: H256::from_low_u64_be(333),
        current_pillar_block_period: Some(20),
        current_pillar_block_hash: Some(H256::from_low_u64_be(111)),
        first_pillar_block_period: 10,
        pillar_blocks_interval: 10,
        vote_already_known: false,
    })
    .unwrap();

    assert!(!plan.is_relevant);
    assert_eq!(
        plan.status,
        PillarVoteRelevanceStatus::VoteBlockHashMismatch
    );
}

#[test]
fn relevance_plan_accepts_future_period_relative_to_current_block() {
    let plan = plan_pillar_vote_relevance(PillarVoteRelevanceFact {
        vote_period: 31,
        vote_block_hash: H256::from_low_u64_be(333),
        current_pillar_block_period: Some(20),
        current_pillar_block_hash: Some(H256::from_low_u64_be(111)),
        first_pillar_block_period: 10,
        pillar_blocks_interval: 10,
        vote_already_known: false,
    })
    .unwrap();

    assert!(plan.is_relevant);
    assert_eq!(plan.status, PillarVoteRelevanceStatus::Relevant);
}

#[test]
fn relevance_plan_rejects_vote_when_already_known() {
    let plan = plan_pillar_vote_relevance(PillarVoteRelevanceFact {
        vote_period: 31,
        vote_block_hash: H256::from_low_u64_be(333),
        current_pillar_block_period: Some(20),
        current_pillar_block_hash: Some(H256::from_low_u64_be(333)),
        first_pillar_block_period: 10,
        pillar_blocks_interval: 10,
        vote_already_known: true,
    })
    .unwrap();

    assert!(!plan.is_relevant);
    assert_eq!(plan.status, PillarVoteRelevanceStatus::VoteAlreadyKnown);
}

#[test]
fn bundle_plan_accepts_unique_votes_when_threshold_is_met() {
    let planner = PillarVoteBundlePlanner::new(10, H256::from_low_u64_be(1234), 6);
    let votes = [
        fact(11, 10, 1234, 1, 1),
        fact(12, 10, 1234, 2, 2),
        fact(13, 10, 1234, 3, 3),
    ];

    let plan = planner.plan(&votes);

    assert_eq!(plan.status, PillarVoteBundleValidationStatus::Valid);
    assert_eq!(plan.block_weight, 6);
    assert_eq!(plan.selected_weight, 6);
    assert_eq!(
        plan.accepted_votes,
        vec![
            PillarVoteBundleAcceptedVote {
                vote_hash: H256::from_low_u64_be(11),
                weight: 1
            },
            PillarVoteBundleAcceptedVote {
                vote_hash: H256::from_low_u64_be(12),
                weight: 2
            },
            PillarVoteBundleAcceptedVote {
                vote_hash: H256::from_low_u64_be(13),
                weight: 3
            },
        ]
    );
}

#[test]
fn bundle_plan_below_threshold_returns_empty_selection() {
    let planner = PillarVoteBundlePlanner::new(10, H256::from_low_u64_be(1235), 10);
    let votes = [fact(21, 10, 1235, 1, 3), fact(22, 10, 1235, 2, 3)];

    let plan = planner.plan(&votes);

    assert_eq!(
        plan.status,
        PillarVoteBundleValidationStatus::ThresholdNotReached
    );
    assert_eq!(plan.block_weight, 6);
    assert_eq!(plan.selected_weight, 0);
    assert!(plan.accepted_votes.is_empty());
}

#[test]
fn bundle_plan_rejects_period_and_block_mismatch() {
    let planner = PillarVoteBundlePlanner::new(11, H256::from_low_u64_be(1111), 3);

    let mismatch_period = fact(31, 12, 1111, 1, 4);
    let mismatch_block = fact(32, 11, 1112, 2, 4);

    let period_plan = planner.plan(&[mismatch_period]);
    assert_eq!(
        period_plan.status,
        PillarVoteBundleValidationStatus::VotePeriodMismatch
    );
    assert_eq!(period_plan.first_bad_vote_hash, H256::from_low_u64_be(31));

    let block_plan = planner.plan(&[mismatch_block]);
    assert_eq!(
        block_plan.status,
        PillarVoteBundleValidationStatus::VoteBlockHashMismatch
    );
    assert_eq!(block_plan.first_bad_vote_hash, H256::from_low_u64_be(32));
}

#[test]
fn bundle_plan_rejects_prevalidation_and_zero_weight_failures() {
    let planner = PillarVoteBundlePlanner::new(10, H256::from_low_u64_be(2222), 5);

    let prevalidation_plan = planner.plan(&[PillarVoteFact {
        prevalidated: false,
        ..fact(41, 10, 2222, 1, 3)
    }]);
    assert_eq!(
        prevalidation_plan.status,
        PillarVoteBundleValidationStatus::PrevalidationFailed
    );
    assert_eq!(
        prevalidation_plan.first_bad_vote_hash,
        H256::from_low_u64_be(41)
    );

    let zero_weight_plan = planner.plan(&[fact(42, 10, 2222, 2, 0)]);
    assert_eq!(
        zero_weight_plan.status,
        PillarVoteBundleValidationStatus::ZeroWeight
    );
    assert_eq!(
        zero_weight_plan.first_bad_vote_hash,
        H256::from_low_u64_be(42)
    );
}

#[test]
fn bundle_plan_rejects_voter_conflicts_without_recounting_duplicates() {
    let planner = PillarVoteBundlePlanner::new(10, H256::from_low_u64_be(3333), 6);
    let duplicate = fact(51, 10, 3333, 1, 3);

    let duplicate_plan = planner.plan(&[duplicate.clone(), duplicate, fact(52, 10, 3333, 2, 3)]);
    assert_eq!(
        duplicate_plan.status,
        PillarVoteBundleValidationStatus::Valid
    );
    assert_eq!(duplicate_plan.block_weight, 6);
    assert_eq!(
        duplicate_plan
            .accepted_votes
            .iter()
            .map(|vote| vote.vote_hash)
            .collect::<Vec<_>>(),
        vec![H256::from_low_u64_be(51), H256::from_low_u64_be(52)]
    );

    let conflict_plan = planner.plan(&[fact(61, 10, 3333, 1, 3), fact(62, 10, 3333, 1, 3)]);
    assert_eq!(
        conflict_plan.status,
        PillarVoteBundleValidationStatus::VoterConflict
    );
    assert_eq!(conflict_plan.first_bad_vote_hash, H256::from_low_u64_be(62));
}

fn signature(seed: u8) -> [u8; 65] {
    let mut signature = [seed; 65];
    signature[64] = seed & 1;
    signature
}

fn vote(period: u64, block: u64, voter: u64, vote_hash: u64, weight: u64) -> VerifiedPillarVote {
    VerifiedPillarVote::from_parts(
        PillarVote {
            period,
            block_hash: H256::from_low_u64_be(block),
            signature: signature(vote_hash as u8),
        },
        H256::from_low_u64_be(vote_hash),
        H160::from_low_u64_be(voter),
        weight,
    )
    .unwrap()
}

#[test]
fn initializes_period_once_without_overwriting_threshold() {
    let mut votes = PillarVotes::new();

    assert!(votes.initialize_period_data(10, 7));
    assert!(!votes.initialize_period_data(10, 99));

    assert!(votes.period_data_initialized(10));
    assert_eq!(votes.threshold(10), Some(7));
}

#[test]
fn vote_exists_matches_exact_period_block_and_hash() {
    let mut votes = PillarVotes::new();
    votes.initialize_period_data(11, 1);
    let accepted = vote(11, 100, 1, 7, 5);
    let different_block = vote(11, 101, 1, 7, 5);

    assert!(!votes.vote_exists(&accepted));
    votes.add_verified_vote(accepted.clone()).unwrap();

    assert!(votes.vote_exists(&accepted));
    assert!(!votes.vote_exists(&different_block));
    assert_eq!(votes.vote_weight(11, H256::from_low_u64_be(100)), 5);
    assert_eq!(votes.len(), 1);
}

#[test]
fn duplicate_vote_hash_is_accepted_without_recount() {
    let mut votes = PillarVotes::new();
    votes.initialize_period_data(12, 100);
    let accepted = vote(12, 100, 1, 9, 6);

    let first = votes.add_verified_vote(accepted.clone()).unwrap();
    let second = votes.add_verified_vote(accepted.clone()).unwrap();

    assert!(first.accepted);
    assert!(!first.duplicate);
    assert!(second.accepted);
    assert!(second.duplicate);
    assert_eq!(second.block_weight, 6);
    assert_eq!(
        votes
            .get_verified_votes(12, H256::from_low_u64_be(100), false)
            .votes
            .len(),
        1
    );
}

#[test]
fn duplicate_verified_hash_records_the_supplied_voter_without_recounting() {
    let mut votes = PillarVotes::new();
    votes.initialize_period_data(12, 1);
    votes.add_verified_vote(vote(12, 100, 1, 9, 6)).unwrap();
    let duplicate = votes.add_verified_vote(vote(12, 100, 2, 9, 6)).unwrap();
    assert!(duplicate.duplicate);
    assert_eq!(duplicate.block_weight, 6);
    let conflict = votes.add_verified_vote(vote(12, 101, 2, 10, 6)).unwrap();
    assert_eq!(
        conflict.conflicting_vote_hash,
        Some(H256::from_low_u64_be(9))
    );
}

#[test]
fn same_voter_different_hash_is_rejected_without_mutation() {
    let mut votes = PillarVotes::new();
    votes.initialize_period_data(13, 1);
    let first = vote(13, 100, 1, 10, 4);
    let conflict = vote(13, 101, 1, 11, 8);

    votes.add_verified_vote(first.clone()).unwrap();
    assert!(!votes.is_unique_vote(&conflict));
    let outcome = votes.add_verified_vote(conflict.clone()).unwrap();

    assert!(!outcome.accepted);
    assert_eq!(outcome.conflicting_vote_hash, Some(first.vote_hash));
    assert!(!votes.vote_exists(&conflict));
    assert_eq!(votes.len(), 1);
}

#[test]
fn missing_period_is_an_explicit_error() {
    let mut votes = PillarVotes::new();

    assert!(votes.add_verified_vote(vote(14, 100, 1, 12, 1)).is_err());
}

#[test]
fn above_threshold_returns_empty_when_block_weight_is_low() {
    let mut votes = PillarVotes::new();
    votes.initialize_period_data(15, 10);
    votes.add_verified_vote(vote(15, 100, 1, 13, 4)).unwrap();
    votes.add_verified_vote(vote(15, 100, 2, 14, 5)).unwrap();

    let lookup = votes.get_verified_votes(15, H256::from_low_u64_be(100), true);

    assert!(!lookup.threshold_met);
    assert_eq!(lookup.block_weight, 9);
    assert_eq!(lookup.selected_weight, 0);
    assert!(lookup.votes.is_empty());
}

#[test]
fn above_threshold_selects_minimum_weighted_prefix() {
    let mut votes = PillarVotes::new();
    votes.initialize_period_data(16, 7);
    let low = vote(16, 100, 1, 21, 1);
    let high = vote(16, 100, 2, 22, 5);
    let mid = vote(16, 100, 3, 23, 2);
    votes.add_verified_vote(low).unwrap();
    votes.add_verified_vote(high.clone()).unwrap();
    votes.add_verified_vote(mid.clone()).unwrap();

    let lookup = votes.get_verified_votes(16, H256::from_low_u64_be(100), true);

    assert!(lookup.threshold_met);
    assert_eq!(lookup.block_weight, 8);
    assert_eq!(lookup.selected_weight, 7);
    assert_eq!(
        lookup
            .votes
            .iter()
            .map(|vote| vote.vote_hash)
            .collect::<Vec<_>>(),
        vec![high.vote_hash, mid.vote_hash]
    );
}

#[test]
fn equal_weight_threshold_selection_uses_vote_hash_tie_breaker() {
    let mut votes = PillarVotes::new();
    votes.initialize_period_data(17, 8);
    let later_hash = vote(17, 100, 1, 31, 4);
    let earlier_hash = vote(17, 100, 2, 30, 4);
    let lower_weight = vote(17, 100, 3, 29, 3);
    votes.add_verified_vote(later_hash).unwrap();
    votes.add_verified_vote(earlier_hash.clone()).unwrap();
    votes.add_verified_vote(lower_weight).unwrap();

    let lookup = votes.get_verified_votes(17, H256::from_low_u64_be(100), true);

    assert_eq!(lookup.selected_weight, 8);
    assert_eq!(
        lookup
            .votes
            .iter()
            .map(|vote| vote.vote_hash)
            .collect::<Vec<_>>(),
        vec![H256::from_low_u64_be(30), H256::from_low_u64_be(31)]
    );
}

#[test]
fn all_votes_lookup_uses_vote_hash_order() {
    let mut votes = PillarVotes::new();
    votes.initialize_period_data(18, 1);
    votes.add_verified_vote(vote(18, 100, 1, 42, 1)).unwrap();
    votes.add_verified_vote(vote(18, 100, 2, 40, 1)).unwrap();
    votes.add_verified_vote(vote(18, 100, 3, 41, 1)).unwrap();

    let lookup = votes.get_verified_votes(18, H256::from_low_u64_be(100), false);

    assert_eq!(
        lookup
            .votes
            .iter()
            .map(|vote| vote.vote_hash)
            .collect::<Vec<_>>(),
        vec![
            H256::from_low_u64_be(40),
            H256::from_low_u64_be(41),
            H256::from_low_u64_be(42)
        ]
    );
}

#[test]
fn erase_votes_removes_only_periods_below_min_period() {
    let mut votes = PillarVotes::new();
    for period in [20, 21, 22] {
        votes.initialize_period_data(period, 1);
        votes
            .add_verified_vote(vote(period, 100, period, period, 1))
            .unwrap();
    }

    votes.erase_votes(21);

    assert!(!votes.period_data_initialized(20));
    assert!(votes.period_data_initialized(21));
    assert!(votes.period_data_initialized(22));
    assert_eq!(votes.len(), 2);
    assert_eq!(
        votes
            .snapshot_votes()
            .into_iter()
            .map(|vote| vote.period())
            .collect::<Vec<_>>(),
        vec![21, 22]
    );
}

#[test]
fn zero_weight_vote_fact_is_rejected() {
    assert!(vote_result(23, 100, 1, 50, 0).is_err());
}

fn vote_result(
    period: u64,
    block: u64,
    voter: u64,
    vote_hash: u64,
    weight: u64,
) -> Result<VerifiedPillarVote> {
    VerifiedPillarVote::from_parts(
        PillarVote {
            period,
            block_hash: H256::from_low_u64_be(block),
            signature: signature(vote_hash as u8),
        },
        H256::from_low_u64_be(vote_hash),
        H160::from_low_u64_be(voter),
        weight,
    )
}

#[test]
fn weight_overflow_is_an_explicit_error() {
    let mut votes = PillarVotes::new();
    votes.initialize_period_data(24, 1);
    votes
        .add_verified_vote(vote(24, 100, 1, 51, u64::MAX))
        .unwrap();

    assert!(votes.add_verified_vote(vote(24, 100, 2, 52, 1)).is_err());
    let retry = votes.add_verified_vote(vote(24, 101, 2, 53, 1)).unwrap();
    assert!(retry.accepted);
    assert_eq!(retry.block_weight, 1);
}
