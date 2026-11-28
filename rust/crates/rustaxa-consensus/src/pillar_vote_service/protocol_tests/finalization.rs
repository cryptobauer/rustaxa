//! Checks preparation identity, durable rows and exact acknowledgement rules.

use super::*;

#[test]
fn pbft_service_pillar_prepares_and_acknowledges_block_for_pbft_with_owned_storage() {
    let temp_dir = unique_temp_dir("rustaxa_bridge_pillar_runtime_finalization");
    {
        let storage = create_storage(temp_dir.to_str().expect("temp path should be valid UTF-8"))
            .expect("storage should initialize");
        let runtime = create_pillar_test_service_from_storage(&storage)
            .expect("pillar runtime should initialize");
        let pillar_storage = create_pillar_chain_storage(&storage);
        let (block, current_data_rlp) = current_data(41);
        runtime
            .pbft_service_pillar_apply_current_block_data(current_data_rlp)
            .expect("current block should apply");
        let signing_key = SigningKey::from_slice(&[0x24; 32]).unwrap();
        let (vote, _) = signed_vote_with_key_and_hash(&signing_key, 42, block.hash());
        let block_rlp = block.encode_rlp();
        runtime
            .pbft_service_pillar_prepare_trusted_single_vote_admission(vote.encode_rlp())
            .expect("trusted vote should prepare");

        let applied = runtime
            .pbft_service_pillar_apply_prepared_single_vote_admission(
                PillarVoteSingleAdmissionApplyInput {
                    vote_hash: vote.hash(true).into(),
                    validator_vote_count: 6,
                    has_total_eligible_vote_count: true,
                    total_eligible_vote_count: 8,
                },
            )
            .expect("vote should apply");
        assert_eq!(applied.status, PILLAR_VOTE_STATUS_VALID);
        assert!(applied.accepted);

        let prepared = runtime
            .pbft_service_pillar_prepare_finalized_block_for_pbft(PillarBlockFinalizationRequest {
                requested_pillar_block_hash: vote.block_hash.into(),
            })
            .expect("pillar finalization should prepare");

        assert_eq!(prepared.status, 0);
        assert!(prepared.success);
        assert!(prepared.should_emit);
        assert!(prepared.has_prepared_pillar_block);
        assert_eq!(prepared.prepared_pillar_block_period, 41);
        assert_eq!(prepared.prepared_pillar_block_rlp, block_rlp);
        assert_eq!(prepared.selected_vote_count, 1);
        assert_eq!(prepared.votes.len(), 1);
        assert_eq!(
            prepared.votes[0].vote_hash,
            Into::<[u8; 32]>::into(vote.hash(true))
        );

        pillar_storage
            .pillar_chain_storage_apply_finalized_block(41, block_rlp.clone())
            .expect("PBFT primary batch fixture should persist the prepared row");
        let acknowledged = runtime
            .pbft_service_pillar_ack_finalize_block_for_pbft(
                PillarBlockFinalizationAcknowledgeRequest {
                    anchor_generation: prepared.preparation_anchor_generation,
                    preparation_token: prepared.preparation_token,
                },
            )
            .expect("pillar finalization should acknowledge");
        assert!(acknowledged.should_emit);

        assert_eq!(acknowledged.latest_finalized_period, 41);
        assert_eq!(
            acknowledged.latest_finalized_hash,
            Into::<[u8; 32]>::into(block.hash())
        );
        assert_eq!(
            pillar_storage
                .pillar_chain_storage_load_block(41)
                .expect("persisted prepared row should remain durable"),
            block_rlp
        );
        assert_eq!(
            runtime
                .pbft_service_pillar_latest_finalized_block_rlp()
                .expect("runtime latest-finalized snapshot should update"),
            block_rlp,
        );
    }
    let _ = std::fs::remove_dir_all(temp_dir);
}

#[test]
fn runtime_finalization_derives_anchor_and_suppresses_period_overflow() {
    let temp_dir = unique_temp_dir("rustaxa_bridge_pillar_finalize_overflow");
    {
        let storage = create_storage(temp_dir.to_str().unwrap()).unwrap();
        let runtime = create_pillar_test_service_from_storage(&storage).unwrap();
        let (block, current_rlp) = current_data(u64::MAX);
        runtime
            .pbft_service_pillar_apply_current_block_data(current_rlp)
            .unwrap();
        let result = runtime
            .pbft_service_pillar_prepare_finalized_block_for_pbft(PillarBlockFinalizationRequest {
                requested_pillar_block_hash: block.hash().into(),
            })
            .unwrap();
        assert_eq!(result.status, 3);
        assert_eq!(result.current_period, u64::MAX);
        assert_eq!(result.current_hash, Into::<[u8; 32]>::into(block.hash()));
        assert!(!result.should_request_votes);
        assert!(!result.has_request_votes_period);
    }
    let _ = std::fs::remove_dir_all(temp_dir);
}

#[test]
fn runtime_finalization_prepares_already_finalized_without_votes_after_ack_cleanup() {
    let temp_dir = unique_temp_dir("rustaxa_bridge_pillar_already_finalized_replay");
    {
        let storage = create_storage(temp_dir.to_str().expect("temp path should be valid UTF-8"))
            .expect("storage should initialize");
        let runtime = create_pillar_test_service_from_storage(&storage).unwrap();
        let (block, current_rlp) = current_data(41);
        let pillar_storage = create_pillar_chain_storage(&storage);
        runtime
            .pbft_service_pillar_apply_current_block_data(current_rlp.clone())
            .unwrap();
        let signing_key = SigningKey::from_slice(&[0x30; 32]).unwrap();
        let (vote, _) = signed_vote_with_key_and_hash(&signing_key, 42, block.hash());
        runtime
            .pbft_service_pillar_prepare_trusted_single_vote_admission(vote.encode_rlp())
            .unwrap();
        runtime
            .pbft_service_pillar_apply_prepared_single_vote_admission(
                PillarVoteSingleAdmissionApplyInput {
                    vote_hash: vote.hash(true).into(),
                    validator_vote_count: 6,
                    has_total_eligible_vote_count: true,
                    total_eligible_vote_count: 8,
                },
            )
            .unwrap();
        let prepared = runtime
            .pbft_service_pillar_prepare_finalized_block_for_pbft(PillarBlockFinalizationRequest {
                requested_pillar_block_hash: vote.block_hash.into(),
            })
            .unwrap();
        pillar_storage
            .pillar_chain_storage_apply_finalized_block(41, block.encode_rlp())
            .unwrap();
        runtime
            .pbft_service_pillar_ack_finalize_block_for_pbft(
                PillarBlockFinalizationAcknowledgeRequest {
                    anchor_generation: prepared.preparation_anchor_generation,
                    preparation_token: prepared.preparation_token,
                },
            )
            .unwrap();

        let replayed = runtime
            .pbft_service_pillar_prepare_finalized_block_for_pbft(PillarBlockFinalizationRequest {
                requested_pillar_block_hash: vote.block_hash.into(),
            })
            .unwrap();
        assert_eq!(replayed.status, 4);
        assert!(!replayed.has_prepared_pillar_block);
        assert!(!replayed.should_emit);
        assert!(replayed.votes.is_empty());
    }
    let _ = std::fs::remove_dir_all(temp_dir);
}

#[test]
fn runtime_finalization_prepare_is_reused_within_generation_for_same_block() {
    let temp_dir = unique_temp_dir("rustaxa_bridge_pillar_finalization_reuse");
    {
        let storage = create_storage(temp_dir.to_str().expect("temp path should be valid UTF-8"))
            .expect("storage should initialize");
        let runtime = create_pillar_test_service_from_storage(&storage).unwrap();
        let (block, current_rlp) = current_data(41);
        runtime
            .pbft_service_pillar_apply_current_block_data(current_rlp.clone())
            .unwrap();
        let signing_key = SigningKey::from_slice(&[0x20; 32]).unwrap();
        let (vote, _) = signed_vote_with_key_and_hash(&signing_key, 42, block.hash());
        runtime
            .pbft_service_pillar_prepare_trusted_single_vote_admission(vote.encode_rlp())
            .unwrap();
        runtime
            .pbft_service_pillar_apply_prepared_single_vote_admission(
                PillarVoteSingleAdmissionApplyInput {
                    vote_hash: vote.hash(true).into(),
                    validator_vote_count: 6,
                    has_total_eligible_vote_count: true,
                    total_eligible_vote_count: 8,
                },
            )
            .unwrap();

        let first = runtime
            .pbft_service_pillar_prepare_finalized_block_for_pbft(PillarBlockFinalizationRequest {
                requested_pillar_block_hash: vote.block_hash.into(),
            })
            .expect("first finalization prepare should succeed");
        let second = runtime
            .pbft_service_pillar_prepare_finalized_block_for_pbft(PillarBlockFinalizationRequest {
                requested_pillar_block_hash: vote.block_hash.into(),
            })
            .expect("second finalization prepare should reuse");

        assert!(first.has_prepared_pillar_block);
        assert!(second.has_prepared_pillar_block);
        assert_eq!(first.preparation_token, second.preparation_token);
        assert_eq!(
            runtime
                .pillar
                .lock(false)
                .unwrap()
                .pillar_block_finalization_preparations
                .lock()
                .unwrap()
                .len(),
            1
        );
    }
    let _ = std::fs::remove_dir_all(temp_dir);
}

#[test]
fn runtime_finalization_ack_preserves_token_until_prepared_row_is_persistent_and_matching() {
    let temp_dir = unique_temp_dir("rustaxa_bridge_pillar_finalization_ack_retry");
    {
        let storage = create_storage(temp_dir.to_str().unwrap()).expect("storage should open");
        let runtime = create_pillar_test_service_from_storage(&storage).unwrap();
        let pillar_storage = create_pillar_chain_storage(&storage);
        let (block, current_rlp) = current_data(41);
        runtime
            .pbft_service_pillar_apply_current_block_data(current_rlp)
            .unwrap();
        let signing_key = SigningKey::from_slice(&[0x50; 32]).unwrap();
        let (vote, _) = signed_vote_with_key_and_hash(&signing_key, 42, block.hash());
        runtime
            .pbft_service_pillar_prepare_trusted_single_vote_admission(vote.encode_rlp())
            .unwrap();
        runtime
            .pbft_service_pillar_apply_prepared_single_vote_admission(
                PillarVoteSingleAdmissionApplyInput {
                    vote_hash: vote.hash(true).into(),
                    validator_vote_count: 6,
                    has_total_eligible_vote_count: true,
                    total_eligible_vote_count: 8,
                },
            )
            .unwrap();

        let prepared = runtime
            .pbft_service_pillar_prepare_finalized_block_for_pbft(PillarBlockFinalizationRequest {
                requested_pillar_block_hash: vote.block_hash.into(),
            })
            .unwrap();
        let ack_request = |generation: u64, token: u64| PillarBlockFinalizationAcknowledgeRequest {
            anchor_generation: generation,
            preparation_token: token,
        };

        let missing = runtime
            .pbft_service_pillar_ack_finalize_block_for_pbft(ack_request(
                prepared.preparation_anchor_generation,
                prepared.preparation_token,
            ))
            .expect_err("prepared pillar row should be required");
        assert!(
            missing
                .to_string()
                .contains("PILLAR_BLOCK_FINALIZATION_PREPARED_BLOCK_NOT_PERSISTENT")
        );

        let wrong_block = PillarBlock {
            period: 41,
            state_root: H256::from_low_u64_be(99),
            previous_pillar_block_hash: block.previous_pillar_block_hash,
            bridge_root: block.bridge_root,
            epoch: 4.into(),
            validator_vote_count_changes: Vec::new(),
        }
        .encode_rlp();
        pillar_storage
            .pillar_chain_storage_apply_finalized_block(41, wrong_block)
            .unwrap();

        let stale = runtime
            .pbft_service_pillar_ack_finalize_block_for_pbft(ack_request(
                prepared.preparation_anchor_generation,
                prepared.preparation_token,
            ))
            .expect_err("prepared block hash mismatch should preserve token");
        assert!(
            stale
                .to_string()
                .contains("PILLAR_BLOCK_FINALIZATION_PREPARED_BLOCK_MISMATCH")
        );

        pillar_storage
            .pillar_chain_storage_apply_finalized_block(41, block.encode_rlp())
            .unwrap();
        let acknowledged = runtime
            .pbft_service_pillar_ack_finalize_block_for_pbft(ack_request(
                prepared.preparation_anchor_generation,
                prepared.preparation_token,
            ))
            .expect("matching persisted prepared pillar row should allow ack");
        assert!(acknowledged.should_emit);
        assert_eq!(acknowledged.latest_finalized_period, 41);
        assert_eq!(
            acknowledged.latest_finalized_hash,
            Into::<[u8; 32]>::into(block.hash())
        );
    }
    let _ = std::fs::remove_dir_all(temp_dir);
}

#[test]
fn pbft_service_pillar_finalization_ack_rejects_reused_token() {
    let temp_dir = unique_temp_dir("rustaxa_bridge_pillar_prep_token_reuse");
    {
        let storage = create_storage(temp_dir.to_str().expect("temp path should be valid UTF-8"))
            .expect("storage should initialize");
        let runtime = create_pillar_test_service_from_storage(&storage).unwrap();
        let pillar_storage = create_pillar_chain_storage(&storage);
        let (block, current_rlp) = current_data(41);
        runtime
            .pbft_service_pillar_apply_current_block_data(current_rlp.clone())
            .unwrap();
        let signing_key = SigningKey::from_slice(&[0x31; 32]).unwrap();
        let (vote, _) = signed_vote_with_key_and_hash(&signing_key, 42, block.hash());
        runtime
            .pbft_service_pillar_prepare_trusted_single_vote_admission(vote.encode_rlp())
            .unwrap();
        runtime
            .pbft_service_pillar_apply_prepared_single_vote_admission(
                PillarVoteSingleAdmissionApplyInput {
                    vote_hash: vote.hash(true).into(),
                    validator_vote_count: 6,
                    has_total_eligible_vote_count: true,
                    total_eligible_vote_count: 8,
                },
            )
            .unwrap();
        let prepared = runtime
            .pbft_service_pillar_prepare_finalized_block_for_pbft(PillarBlockFinalizationRequest {
                requested_pillar_block_hash: vote.block_hash.into(),
            })
            .unwrap();
        pillar_storage
            .pillar_chain_storage_apply_finalized_block(41, block.encode_rlp())
            .unwrap();
        runtime
            .pbft_service_pillar_ack_finalize_block_for_pbft(
                PillarBlockFinalizationAcknowledgeRequest {
                    anchor_generation: prepared.preparation_anchor_generation,
                    preparation_token: prepared.preparation_token,
                },
            )
            .unwrap();

        let repeated = runtime
            .pbft_service_pillar_ack_finalize_block_for_pbft(
                PillarBlockFinalizationAcknowledgeRequest {
                    anchor_generation: prepared.preparation_anchor_generation,
                    preparation_token: prepared.preparation_token,
                },
            )
            .expect_err("reused token should reject");
        assert!(
            repeated
                .to_string()
                .contains("PILLAR_BLOCK_FINALIZATION_ACK_TOKEN_REUSED")
        );
    }
    let _ = std::fs::remove_dir_all(temp_dir);
}

#[test]
fn pbft_service_pillar_finalization_ack_rejects_stale_generation() {
    let temp_dir = unique_temp_dir("rustaxa_bridge_pillar_prep_token_stale_generation");
    {
        let storage = create_storage(temp_dir.to_str().unwrap()).unwrap();
        let runtime = create_pillar_test_service_from_storage(&storage).unwrap();
        let (block, current_rlp) = current_data(41);
        runtime
            .pbft_service_pillar_apply_current_block_data(current_rlp.clone())
            .unwrap();
        let signing_key = SigningKey::from_slice(&[0x32; 32]).unwrap();
        let (vote, _) = signed_vote_with_key_and_hash(&signing_key, 42, block.hash());
        runtime
            .pbft_service_pillar_prepare_trusted_single_vote_admission(vote.encode_rlp())
            .unwrap();
        runtime
            .pbft_service_pillar_apply_prepared_single_vote_admission(
                PillarVoteSingleAdmissionApplyInput {
                    vote_hash: vote.hash(true).into(),
                    has_total_eligible_vote_count: true,
                    total_eligible_vote_count: 8,
                    validator_vote_count: 6,
                },
            )
            .unwrap();
        let prepared = runtime
            .pbft_service_pillar_prepare_finalized_block_for_pbft(PillarBlockFinalizationRequest {
                requested_pillar_block_hash: vote.block_hash.into(),
            })
            .unwrap();

        runtime
            .pbft_service_pillar_apply_current_block_data(current_data(42).1)
            .unwrap();
        let stale = runtime
            .pbft_service_pillar_ack_finalize_block_for_pbft(
                PillarBlockFinalizationAcknowledgeRequest {
                    anchor_generation: prepared.preparation_anchor_generation,
                    preparation_token: prepared.preparation_token,
                },
            )
            .expect_err("stale generation should reject");
        assert!(
            stale
                .to_string()
                .contains("PILLAR_BLOCK_FINALIZATION_ACK_STALE_GENERATION")
        );
    }
    let _ = std::fs::remove_dir_all(temp_dir);
}
