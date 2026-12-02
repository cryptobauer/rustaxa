//! Checks reward vote selection and missing payloads.

use super::*;

#[test]
fn runtime_selects_reward_payloads_from_reverse_round_in_requested_order() {
    let mut runtime = PbftVoteAdmissionRuntime::new();
    let reward_block = [6; 32];
    let preferred = VerifiedVote::new(
        H256::from_low_u64_be(1),
        H256::from(reward_block),
        H160::from_low_u64_be(1),
        12,
        1,
        3,
        PbftVoteType::Cert,
        1,
    )
    .unwrap();
    runtime
        .verified_votes_mut()
        .add_verified_vote(preferred, None)
        .unwrap();
    runtime.reward_vote_cursor = Some(RewardVoteCursor {
        period: 12,
        round: 1,
        step: 3,
        block_hash: reward_block.into(),
    });

    let first = vote_rlp_for(reward_block, 12, 2, 3, NODE_SECRET);
    let second = vote_rlp_for(reward_block, 12, 2, 3, NODE_SECRET_TWO);
    let first_validation = validation(&first);
    let second_validation = validation(&second);
    runtime
        .admit_validated_vote(&first, &first_validation, flags(), context(Some(80)))
        .unwrap();
    runtime
        .admit_validated_vote(&second, &second_validation, flags(), context(Some(80)))
        .unwrap();

    let selection = runtime
        .select_reward_vote_payloads(
            13,
            vec![second_validation.vote_hash, first_validation.vote_hash],
        )
        .unwrap();

    assert!(selection.accepted);
    assert_eq!(selection.selected_round, 2);
    assert_eq!(
        selection.selected_vote_hashes,
        vec![second_validation.vote_hash, first_validation.vote_hash]
    );
    assert_eq!(selection.selected_records.len(), 2);
    assert_eq!(
        selection.selected_records[0].hash,
        second_validation.vote_hash
    );
    assert_eq!(
        selection.selected_records[1].hash,
        first_validation.vote_hash
    );
}

#[test]
fn runtime_errors_when_selected_reward_payload_is_missing() {
    let mut runtime = PbftVoteAdmissionRuntime::new();
    let vote_hash = H256::from_low_u64_be(77);
    let reward_block = H256::from_low_u64_be(88);
    let metadata_only_vote = VerifiedVote::new(
        vote_hash,
        reward_block,
        H160::from_low_u64_be(9),
        12,
        1,
        3,
        PbftVoteType::Cert,
        1,
    )
    .unwrap();
    runtime
        .verified_votes_mut()
        .add_verified_vote(metadata_only_vote, None)
        .unwrap();
    runtime.reward_vote_cursor = Some(RewardVoteCursor {
        period: 12,
        round: 1,
        step: 3,
        block_hash: reward_block,
    });

    let err = runtime
        .select_reward_vote_payloads(13, vec![vote_hash])
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("missing retained weighted payload")
    );
}
