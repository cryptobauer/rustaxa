//! Checks vote bundle generation, exact payloads and weight policy.

use super::*;

#[test]
fn runtime_weighted_bundle_prepare_and_apply_are_generation_bound() {
    let temp_dir = unique_temp_dir("rustaxa_bridge_pillar_stale_bundle");
    {
        let storage = create_storage(temp_dir.to_str().unwrap()).unwrap();
        let runtime = create_pillar_test_service_from_storage(&storage).unwrap();
        let (block, current_rlp) = current_data(41);
        runtime
            .pbft_service_pillar_apply_current_block_data(current_rlp)
            .unwrap();
        let key = SigningKey::from_slice(&[0x26; 32]).unwrap();
        let (vote, _) = signed_vote_with_key_and_hash(&key, 42, block.hash());
        let prepared = runtime
            .pbft_service_pillar_prepare_weighted_rlp_bundle(
                vec![PillarVoteRlpPayload {
                    vote_rlp: vote.encode_rlp(),
                }],
                42,
            )
            .unwrap();
        assert_eq!(prepared.status, 0);
        assert!(prepared.can_query_dpos);
        assert_eq!(prepared.inspections.len(), 1);
        assert_eq!(
            prepared.expected_block_hash,
            Into::<[u8; 32]>::into(block.hash())
        );
        assert_eq!(prepared.anchor_generation, 1);

        runtime
            .pbft_service_pillar_apply_current_block_data(current_data(51).1)
            .unwrap();
        let rejected = runtime
            .pbft_service_pillar_apply_weighted_rlp_bundle(PillarVoteWeightedBundleApplyInput {
                votes: vec![PillarVoteWeightedRlpPayload {
                    vote_rlp: vote.encode_rlp(),
                    weight: 6,
                }],
                required_votes_period: 42,
                threshold: 5,
                anchor_generation: prepared.anchor_generation,
            })
            .unwrap();
        assert_eq!(rejected.status, PILLAR_VOTE_BUNDLE_STATUS_STALE_ANCHOR);
        assert_eq!(rejected.applied_votes, 0);
        assert!(
            !runtime
                .pillar
                .lock(false)
                .unwrap()
                .votes
                .period_data_initialized(42)
        );
    }
    let _ = std::fs::remove_dir_all(temp_dir);
}

#[test]
fn plain_payload_round_trips_vote_rlp_and_hash_fields() {
    let vote = PillarVote {
        period: 50,
        block_hash: H256::from_low_u64_be(99),
        signature: [0x11u8; 65],
    };
    let payload = PillarVotePayload {
        vote_hash: vote.hash(true).into(),
        block_hash: vote.block_hash.into(),
        voter: [5u8; 20],
        period: vote.period,
        weight: 7,
        vote_rlp: vote.encode_rlp(),
    };

    let decoded = payload_to_vote(clone_payload(&payload)).unwrap();
    assert_eq!(decoded.vote.period, payload.period);
    assert_eq!(decoded.voter, H160::from(payload.voter));
    assert_eq!(decoded.weight, payload.weight);
    assert_eq!(decoded.vote.encode_rlp(), payload.vote_rlp);
}

#[test]
fn inspect_bundle_rlps_returns_ordered_vote_identities() {
    let (first, first_voter) = signed_vote(0x21, 40, 1234);
    let (second, second_voter) = signed_vote(0x22, 40, 1234);
    let votes = vec![
        PillarVoteRlpPayload {
            vote_rlp: first.encode_rlp(),
        },
        PillarVoteRlpPayload {
            vote_rlp: second.encode_rlp(),
        },
    ];

    let plan = inspect_pillar_vote_bundle_rlps(&votes).unwrap();

    assert_eq!(plan.status, PILLAR_VOTE_BUNDLE_STATUS_VALID);
    assert_eq!(plan.inspections.len(), 2);
    assert_eq!(plan.inspections[0].vote_hash, first.hash(true).0);
    assert_eq!(plan.inspections[0].voter, first_voter);
    assert_eq!(plan.inspections[1].vote_hash, second.hash(true).0);
    assert_eq!(plan.inspections[1].voter, second_voter);
}

#[test]
fn apply_weighted_rlp_bundle_inserts_selected_votes() {
    let (first, _) = signed_vote(0x31, 40, 1234);
    let (second, _) = signed_vote(0x32, 40, 1234);
    let expected_block_hash = H256::from_low_u64_be(1234).into();
    let votes = vec![
        PillarVoteWeightedRlpPayload {
            vote_rlp: first.encode_rlp(),
            weight: 4,
        },
        PillarVoteWeightedRlpPayload {
            vote_rlp: second.encode_rlp(),
            weight: 3,
        },
    ];
    let mut registry = create_pillar_votes_index();

    let plan = registry
        .pillar_votes_apply_weighted_rlp_bundle(votes, 40, &expected_block_hash, 7)
        .unwrap();

    assert_eq!(plan.status, PILLAR_VOTE_BUNDLE_STATUS_VALID);
    assert!(!plan.insert_failed);
    assert_eq!(plan.applied_votes, 2);
    let lookup = registry.pillar_votes_get_verified_vote_payloads(40, &expected_block_hash, true);
    assert!(lookup.threshold_met);
    assert_eq!(lookup.selected_weight, 7);
    assert_eq!(lookup.votes.len(), 2);
}

#[test]
fn verified_vote_payload_lookup_falls_back_to_matching_stored_period_data() {
    let dir = unique_temp_dir("pillar_payload_lookup_storage_bundle");
    let storage = create_storage(dir.to_string_lossy().as_ref()).expect("storage should open");
    let runtime = create_pillar_test_service_from_storage(&storage)
        .expect("pillar runtime should initialize");
    let period = 94;
    let block = H256::from_low_u64_be(9400);
    let (vote, _) = signed_vote(0x65, period, 9400);
    storage
        .0
        .period()
        .write(
            period,
            &period_data_with_pillar_votes(std::slice::from_ref(&vote)),
        )
        .unwrap();

    let lookup = runtime
        .pbft_service_pillar_get_verified_vote_payloads(period, block.as_fixed_bytes(), true)
        .unwrap();

    assert!(lookup.threshold_met);
    assert_eq!(lookup.block_weight, 0);
    assert_eq!(lookup.selected_weight, 0);
    assert_eq!(lookup.votes.len(), 1);
    assert_eq!(lookup.votes[0].vote_hash, <[u8; 32]>::from(vote.hash(true)));
    assert_eq!(lookup.votes[0].weight, 0);
    assert_eq!(lookup.votes[0].vote_rlp, vote.encode_rlp());

    let mismatched = match runtime.pbft_service_pillar_get_verified_vote_payloads(
        period,
        H256::from_low_u64_be(9401).as_fixed_bytes(),
        true,
    ) {
        Ok(_) => panic!("mismatched storage bundle should be rejected"),
        Err(err) => err,
    };
    assert!(
        mismatched
            .to_string()
            .contains("stored pillar vote bundle does not match")
    );
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn verified_vote_payload_lookup_keeps_live_below_threshold_state() {
    let dir = unique_temp_dir("pillar_payload_lookup_live_below_threshold");
    let storage = create_storage(dir.to_string_lossy().as_ref()).expect("storage should open");
    let runtime = create_pillar_test_service_from_storage(&storage)
        .expect("pillar runtime should initialize");
    let period = 95;
    let block = H256::from_low_u64_be(9500);
    let (live_vote, _) = signed_vote(0x66, period, 9500);
    let (stored_vote, _) = signed_vote(0x67, period, 9500);
    storage
        .0
        .period()
        .write(
            period,
            &period_data_with_pillar_votes(std::slice::from_ref(&stored_vote)),
        )
        .unwrap();
    let (verified_live_vote, _) = signed_rlp_to_verified_vote(live_vote.encode_rlp(), 2)
        .unwrap()
        .expect("signed live vote should verify");
    {
        let mut state = runtime.pillar.lock(false).unwrap();
        assert!(state.votes.initialize_period_data(period, 10));
        state
            .votes
            .add_verified_vote(verified_live_vote)
            .expect("live below-threshold vote should be retained");
    }

    let lookup = runtime
        .pbft_service_pillar_get_verified_vote_payloads(period, block.as_fixed_bytes(), true)
        .unwrap();

    assert!(!lookup.threshold_met);
    assert_eq!(lookup.block_weight, 2);
    assert_eq!(lookup.selected_weight, 0);
    assert!(lookup.votes.is_empty());
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn weighted_rlp_bundle_rejects_zero_external_weight() {
    let (first, _) = signed_vote(0x26, 40, 1234);
    let expected_block_hash = H256::from_low_u64_be(1234).into();
    let votes = vec![PillarVoteWeightedRlpPayload {
        vote_rlp: first.encode_rlp(),
        weight: 0,
    }];

    let mut registry = create_pillar_votes_index();
    let plan = registry
        .pillar_votes_apply_weighted_rlp_bundle(votes, 40, &expected_block_hash, 7)
        .unwrap();

    assert_eq!(plan.status, PILLAR_VOTE_BUNDLE_STATUS_ZERO_WEIGHT);
    assert_eq!(plan.first_bad_vote_hash, first.hash(true).0);
    assert_eq!(plan.applied_votes, 0);
}

#[test]
fn weighted_rlp_bundle_rejects_invalid_signature() {
    let (mut first, _) = signed_vote(0x27, 40, 1234);
    first.signature = [0; 65];
    let expected_block_hash = H256::from_low_u64_be(1234).into();
    let votes = vec![PillarVoteWeightedRlpPayload {
        vote_rlp: first.encode_rlp(),
        weight: 5,
    }];

    let mut registry = create_pillar_votes_index();
    let plan = registry
        .pillar_votes_apply_weighted_rlp_bundle(votes, 40, &expected_block_hash, 7)
        .unwrap();

    assert_eq!(plan.status, PILLAR_VOTE_BUNDLE_STATUS_PREVALIDATION_FAILED);
    assert_eq!(plan.first_bad_vote_hash, first.hash(true).0);
    assert_eq!(plan.applied_votes, 0);
}
