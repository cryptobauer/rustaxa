use super::*;

#[test]
fn startup_blocks_per_year_matches_legacy_formula() {
    assert_eq!(blocks_per_year(2_000, 700).unwrap(), 6_709_787);
    assert!(blocks_per_year(0, 0).is_err());
}

#[test]
fn startup_pillar_vote_draft_hashes_unsigned_canonical_vote() {
    let vote = PillarVote {
        period: 8,
        block_hash: H256::repeat_byte(0x44),
        signature: [0; 65],
    };
    let draft = StartupPillarVoteDraft {
        period: vote.period,
        block_hash: vote.block_hash,
        digest: vote.hash(false),
        wallet_index: 2,
        expected_voter: [0x55; 20],
        validator_vote_count: 3,
        total_eligible_vote_count: 5,
    };
    assert_eq!(draft.digest, vote.hash(false));
    assert_ne!(draft.digest, vote.hash(true));
}
