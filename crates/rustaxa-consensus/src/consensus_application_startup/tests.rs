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

#[test]
fn restored_pillar_vote_needs_weights_only_for_an_unfinalized_anchor() -> Result<()> {
    let previous = PillarBlock {
        period: 4_000,
        state_root: H256::repeat_byte(3),
        previous_pillar_block_hash: H256::zero(),
        bridge_root: H256::repeat_byte(4),
        epoch: 0.into(),
        validator_vote_count_changes: Vec::new(),
    };
    let current = PillarBlock {
        period: 8_000,
        previous_pillar_block_hash: previous.hash(),
        ..previous.clone()
    };
    let vote = PillarVote {
        period: current.period + 1,
        block_hash: current.hash(),
        signature: [0; 65],
    };
    let persisted = StartupPersistedPillarVote {
        vote_rlp: vote.encode_rlp(),
        period: vote.period,
        dpos_period: current.period,
        voter: [0; 20],
    };
    let current = current.encode_rlp();
    assert_eq!(
        persisted.pending_anchor_period(&current, &previous.encode_rlp())?,
        Some(8_000_u64.into())
    );
    assert_eq!(persisted.pending_anchor_period(&current, &current)?, None);
    assert_eq!(
        persisted.pending_anchor_period(&previous.encode_rlp(), &[])?,
        None
    );
    Ok(())
}
