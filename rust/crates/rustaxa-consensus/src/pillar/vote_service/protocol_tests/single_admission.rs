//! Checks threshold, generation, external validation and one-time prepare state.

use super::*;

#[test]
fn single_vote_admission_derives_threshold_from_total_eligible_votes() {
    let mut votes = create_pillar_votes_index();
    let (vote, voter) = signed_vote(0x21, 42, 77);

    let prepared = votes
        .pillar_votes_prepare_single_vote_admission(
            vote.encode_rlp(),
            single_admission_context(vote.block_hash),
        )
        .unwrap();

    assert!(prepared.can_query_dpos);
    assert!(prepared.needs_threshold);
    assert_eq!(prepared.period, 42);
    assert_eq!(H256::from(prepared.block_hash), vote.block_hash);
    assert_eq!(H256::from(prepared.vote_hash), vote.hash(true));
    assert_eq!(prepared.voter, voter);

    let applied = votes
        .pillar_votes_apply_prepared_single_vote_admission(PillarVoteSingleAdmissionApplyInput {
            vote_hash: vote.hash(true).into(),
            validator_vote_count: 6,
            has_total_eligible_vote_count: true,
            total_eligible_vote_count: 8,
        })
        .unwrap();

    assert_eq!(applied.status, PILLAR_VOTE_STATUS_VALID);
    assert!(applied.accepted);
    assert!(!applied.duplicate);
    assert_eq!(applied.block_weight, 6);
    let thresholded =
        votes.pillar_votes_get_verified_vote_payloads(42, vote.block_hash.as_fixed_bytes(), true);
    assert!(thresholded.threshold_met);
    assert_eq!(thresholded.selected_weight, 6);

    let duplicate_prepare = votes
        .pillar_votes_prepare_single_vote_admission(
            vote.encode_rlp(),
            single_admission_context(vote.block_hash),
        )
        .unwrap();
    assert_eq!(duplicate_prepare.status, 1);
    assert!(!duplicate_prepare.can_query_dpos);
}

#[test]
fn runtime_single_admission_rejects_stale_anchor_generation() {
    let temp_dir = unique_temp_dir("rustaxa_bridge_pillar_stale_single");
    {
        let storage = create_storage(temp_dir.to_str().unwrap()).unwrap();
        let runtime = create_pillar_test_service_from_storage(&storage).unwrap();
        let (vote, _) = signed_vote(0x25, 42, 77);
        let prepared = runtime
            .pbft_service_pillar_prepare_single_vote_admission(
                vote.encode_rlp(),
                PillarVoteSingleAdmissionContext {
                    first_pillar_block_period: 41,
                    pillar_blocks_interval: 10,
                },
            )
            .unwrap();
        assert_eq!(prepared.anchor_generation, 0);

        runtime
            .pbft_service_pillar_apply_current_block_data(current_data(41).1)
            .unwrap();
        let rejected = runtime
            .pbft_service_pillar_apply_prepared_single_vote_admission(
                PillarVoteSingleAdmissionApplyInput {
                    vote_hash: vote.hash(true).into(),
                    validator_vote_count: 6,
                    has_total_eligible_vote_count: true,
                    total_eligible_vote_count: 8,
                },
            )
            .unwrap();
        assert_eq!(rejected.status, PILLAR_VOTE_STATUS_STALE_ANCHOR);
        assert!(!rejected.accepted);
        assert!(
            !runtime
                .pillar
                .lock(false)
                .unwrap()
                .votes
                .period_data_initialized(vote.period)
        );
    }
    let _ = std::fs::remove_dir_all(temp_dir);
}

#[test]
fn trusted_prepare_reuses_checked_token_and_cannot_refresh_stale_anchor() {
    let temp_dir = unique_temp_dir("rustaxa_bridge_pillar_checked_token_reuse");
    {
        let storage = create_storage(temp_dir.to_str().unwrap()).unwrap();
        let runtime = create_pillar_test_service_from_storage(&storage).unwrap();
        let (block, current_rlp) = current_data(41);
        runtime
            .pbft_service_pillar_apply_current_block_data(current_rlp)
            .unwrap();
        let key = SigningKey::from_slice(&[0x27; 32]).unwrap();
        let (vote, _) = signed_vote_with_key_and_hash(&key, 42, block.hash());
        let checked = runtime
            .pbft_service_pillar_prepare_single_vote_admission(
                vote.encode_rlp(),
                PillarVoteSingleAdmissionContext {
                    first_pillar_block_period: 41,
                    pillar_blocks_interval: 10,
                },
            )
            .unwrap();
        assert_eq!(checked.anchor_generation, 1);

        runtime
            .pbft_service_pillar_apply_current_block_data(current_data(51).1)
            .unwrap();
        let reused = runtime
            .pbft_service_pillar_prepare_trusted_single_vote_admission(vote.encode_rlp())
            .unwrap();
        assert_eq!(reused.anchor_generation, checked.anchor_generation);
        assert_eq!(reused.current_period, checked.current_period);
        assert_eq!(reused.current_hash, checked.current_hash);

        let rejected = runtime
            .pbft_service_pillar_apply_prepared_single_vote_admission(
                PillarVoteSingleAdmissionApplyInput {
                    vote_hash: vote.hash(true).into(),
                    validator_vote_count: 6,
                    has_total_eligible_vote_count: true,
                    total_eligible_vote_count: 8,
                },
            )
            .unwrap();
        assert_eq!(rejected.status, PILLAR_VOTE_STATUS_STALE_ANCHOR);
    }
    let _ = std::fs::remove_dir_all(temp_dir);
}

#[test]
fn checked_reprepare_after_anchor_change_revalidates_and_stays_untrusted() {
    let temp_dir = unique_temp_dir("rustaxa_bridge_pillar_checked_reprepare");
    {
        let storage = create_storage(temp_dir.to_str().unwrap()).unwrap();
        let runtime = create_pillar_test_service_from_storage(&storage).unwrap();
        let (old_block, old_current_rlp) = current_data(41);
        runtime
            .pbft_service_pillar_apply_current_block_data(old_current_rlp)
            .unwrap();
        let key = SigningKey::from_slice(&[0x2A; 32]).unwrap();
        let (vote, _) = signed_vote_with_key_and_hash(&key, 42, old_block.hash());
        let checked = runtime
            .pbft_service_pillar_prepare_single_vote_admission(
                vote.encode_rlp(),
                PillarVoteSingleAdmissionContext {
                    first_pillar_block_period: 41,
                    pillar_blocks_interval: 10,
                },
            )
            .unwrap();
        assert!(checked.can_query_dpos);
        assert_eq!(checked.anchor_generation, 1);

        let replacement_block = PillarBlock {
            period: 41,
            state_root: H256::from_low_u64_be(999),
            previous_pillar_block_hash: H256::from_low_u64_be(2),
            bridge_root: H256::from_low_u64_be(3),
            epoch: 4.into(),
            validator_vote_count_changes: Vec::new(),
        };
        runtime
            .pbft_service_pillar_apply_current_block_data(
                CurrentPillarBlockDataDb {
                    pillar_block: replacement_block,
                    vote_counts: Vec::new(),
                }
                .encode_rlp(),
            )
            .unwrap();

        let rechecked = runtime
            .pbft_service_pillar_prepare_single_vote_admission(
                vote.encode_rlp(),
                PillarVoteSingleAdmissionContext {
                    first_pillar_block_period: 41,
                    pillar_blocks_interval: 10,
                },
            )
            .unwrap();
        assert_eq!(rechecked.status, 4);
        assert!(!rechecked.can_query_dpos);
        let state = runtime.pillar.lock(false).unwrap();
        let registry = state.single_vote_preparations.lock().unwrap();
        let retained = registry.entries.get(&vote.hash(true)).unwrap();
        assert_eq!(retained.anchor_generation, checked.anchor_generation);
        assert!(!retained.trusted_local_or_restore);
        drop(registry);
        drop(state);

        let rejected = runtime
            .pbft_service_pillar_apply_prepared_single_vote_admission(
                PillarVoteSingleAdmissionApplyInput {
                    vote_hash: vote.hash(true).into(),
                    validator_vote_count: 6,
                    has_total_eligible_vote_count: true,
                    total_eligible_vote_count: 8,
                },
            )
            .unwrap();
        assert_eq!(rejected.status, PILLAR_VOTE_STATUS_STALE_ANCHOR);
    }
    let _ = std::fs::remove_dir_all(temp_dir);
}

#[test]
fn checked_apply_revalidates_identity_after_prepare_race() {
    let temp_dir = unique_temp_dir("rustaxa_bridge_pillar_identity_race");
    {
        let storage = create_storage(temp_dir.to_str().unwrap()).unwrap();
        let runtime = create_pillar_test_service_from_storage(&storage).unwrap();
        let (block, current_rlp) = current_data(41);
        runtime
            .pbft_service_pillar_apply_current_block_data(current_rlp)
            .unwrap();
        let key = SigningKey::from_slice(&[0x28; 32]).unwrap();
        let (vote, _) = signed_vote_with_key_and_hash(&key, 42, block.hash());
        let prepared = runtime
            .pbft_service_pillar_prepare_single_vote_admission(
                vote.encode_rlp(),
                PillarVoteSingleAdmissionContext {
                    first_pillar_block_period: 41,
                    pillar_blocks_interval: 10,
                },
            )
            .unwrap();
        assert!(prepared.can_query_dpos);

        let (conflict, _) = signed_vote_with_key(&key, 42, 999);
        let (conflict, _) = signed_rlp_to_verified_vote(conflict.encode_rlp(), 4)
            .unwrap()
            .unwrap();
        runtime
            .pillar
            .lock(false)
            .unwrap()
            .votes
            .initialize_period_data(42, 5);
        assert!(
            runtime
                .pillar
                .lock(false)
                .unwrap()
                .votes
                .add_verified_vote(conflict)
                .unwrap()
                .accepted
        );

        let rejected = runtime
            .pbft_service_pillar_apply_prepared_single_vote_admission(
                PillarVoteSingleAdmissionApplyInput {
                    vote_hash: vote.hash(true).into(),
                    validator_vote_count: 6,
                    has_total_eligible_vote_count: false,
                    total_eligible_vote_count: 0,
                },
            )
            .unwrap();
        assert_eq!(rejected.status, PILLAR_VOTE_STATUS_NOT_UNIQUE);
        assert!(!rejected.accepted);
    }
    let _ = std::fs::remove_dir_all(temp_dir);
}

#[test]
fn checked_apply_revalidates_relevance_after_duplicate_race() {
    let temp_dir = unique_temp_dir("rustaxa_bridge_pillar_relevance_race");
    {
        let storage = create_storage(temp_dir.to_str().unwrap()).unwrap();
        let runtime = create_pillar_test_service_from_storage(&storage).unwrap();
        let (block, current_rlp) = current_data(41);
        runtime
            .pbft_service_pillar_apply_current_block_data(current_rlp)
            .unwrap();
        let key = SigningKey::from_slice(&[0x29; 32]).unwrap();
        let (vote, _) = signed_vote_with_key_and_hash(&key, 42, block.hash());
        let prepared = runtime
            .pbft_service_pillar_prepare_single_vote_admission(
                vote.encode_rlp(),
                PillarVoteSingleAdmissionContext {
                    first_pillar_block_period: 41,
                    pillar_blocks_interval: 10,
                },
            )
            .unwrap();
        assert!(prepared.can_query_dpos);

        let (inserted, _) = signed_rlp_to_verified_vote(vote.encode_rlp(), 4)
            .unwrap()
            .unwrap();
        runtime
            .pillar
            .lock(false)
            .unwrap()
            .votes
            .initialize_period_data(42, 5);
        assert!(
            runtime
                .pillar
                .lock(false)
                .unwrap()
                .votes
                .add_verified_vote(inserted)
                .unwrap()
                .accepted
        );

        let rejected = runtime
            .pbft_service_pillar_apply_prepared_single_vote_admission(
                PillarVoteSingleAdmissionApplyInput {
                    vote_hash: vote.hash(true).into(),
                    validator_vote_count: 6,
                    has_total_eligible_vote_count: false,
                    total_eligible_vote_count: 0,
                },
            )
            .unwrap();
        assert_eq!(rejected.status, 1);
        assert!(!rejected.accepted);
    }
    let _ = std::fs::remove_dir_all(temp_dir);
}

#[test]
fn single_vote_preparation_registry_is_bounded_and_apply_fails_closed() {
    let temp_dir = unique_temp_dir("rustaxa_bridge_pillar_preparation_bound");
    {
        let storage = create_storage(temp_dir.to_str().unwrap()).unwrap();
        let runtime = create_pillar_test_service_from_storage(&storage).unwrap();
        {
            let state = runtime.pillar.lock(false).unwrap();
            for value in 0..=MAX_SINGLE_VOTE_PREPARATIONS {
                let vote_hash = H256::from_low_u64_be(value as u64);
                state
                    .retain_single_vote_preparation(
                        vote_hash,
                        SingleVotePreparation {
                            vote_rlp: vec![0x80],
                            anchor_generation: 0,
                            period: 1,
                            block_hash: H256::zero(),
                            voter: ethereum_types::H160::zero(),
                            needs_threshold: false,
                            current_anchor: None,
                            first_pillar_block_period: 0,
                            pillar_blocks_interval: 1,
                            trusted_local_or_restore: true,
                        },
                    )
                    .unwrap();
            }
            assert_eq!(
                state.single_vote_preparations.lock().unwrap().entries.len(),
                MAX_SINGLE_VOTE_PREPARATIONS
            );
        }
        let missing = runtime
            .pbft_service_pillar_apply_prepared_single_vote_admission(
                PillarVoteSingleAdmissionApplyInput {
                    vote_hash: H256::zero().into(),
                    validator_vote_count: 1,
                    has_total_eligible_vote_count: true,
                    total_eligible_vote_count: 0,
                },
            )
            .unwrap();
        assert_eq!(missing.status, PILLAR_VOTE_STATUS_MISSING_PREPARATION);
    }
    let _ = std::fs::remove_dir_all(temp_dir);
}

#[test]
fn single_vote_admission_apply_reports_same_voter_conflict() {
    let mut votes = create_pillar_votes_index();
    let signing_key = SigningKey::from_slice(&[0x31; 32]).unwrap();
    let (first, voter) = signed_vote_with_key(&signing_key, 51, 88);
    let (conflict, _) = signed_vote_with_key(&signing_key, 51, 89);

    for vote in [&first, &conflict] {
        let prepared = votes
            .pillar_votes_prepare_trusted_single_vote_admission(vote.encode_rlp())
            .unwrap();
        assert!(prepared.can_query_dpos);
        assert_eq!(prepared.voter, voter);
        let applied = votes
            .pillar_votes_apply_prepared_single_vote_admission(
                PillarVoteSingleAdmissionApplyInput {
                    vote_hash: vote.hash(true).into(),
                    validator_vote_count: 4,
                    has_total_eligible_vote_count: prepared.needs_threshold,
                    total_eligible_vote_count: 8,
                },
            )
            .unwrap();
        if vote.block_hash == first.block_hash {
            assert!(applied.accepted);
        } else {
            assert!(!applied.accepted);
            assert!(applied.conflict_found);
            assert_eq!(H256::from(applied.conflicting_vote_hash), first.hash(true));
        }
    }
}

#[test]
fn single_vote_admission_apply_rejects_invalid_signature() {
    let mut votes = create_pillar_votes_index();
    let (mut vote, _) = signed_vote(0x41, 61, 98);
    vote.signature = [0u8; 65];

    let prepared = votes
        .pillar_votes_prepare_trusted_single_vote_admission(vote.encode_rlp())
        .unwrap();
    assert_eq!(prepared.status, PILLAR_VOTE_STATUS_SIGNATURE_INVALID);
    assert!(!prepared.can_query_dpos);
}
