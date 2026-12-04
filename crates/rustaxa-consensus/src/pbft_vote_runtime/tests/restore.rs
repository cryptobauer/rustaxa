//! Checks durable vote restoration and legacy reward cursor validation.

use super::*;

#[test]
fn runtime_restores_and_deduplicates_persisted_vote_families() {
    let path = crate::test_paths::new_path("rustaxa_verified_votes_restore");
    let storage = Storage::new(Config::new(path.clone())).unwrap();
    let canonical = vote_rlp([8; 32], 3);
    let weighted = build_weighted_pbft_vote_payload(&canonical, 7).unwrap();
    let bundle = build_weighted_pbft_vote_bundle(std::slice::from_ref(&weighted)).unwrap();
    storage
        .pbft()
        .replace_two_t_plus_one_votes(1, &bundle)
        .unwrap();
    storage
        .pbft()
        .write_own_verified_vote(weighted.hash, &weighted.vote_rlp)
        .unwrap();
    storage
        .pbft()
        .write_extra_reward_vote(weighted.hash, &weighted.vote_rlp)
        .unwrap();
    let mut cursor_batch = storage.create_write_batch();
    storage
        .pbft()
        .write_finalized_reward_vote_cursor_in_batch(
            &mut cursor_batch,
            rustaxa_storage::StoredFinalizedRewardVoteCursor {
                period: 12,
                round: 2,
                step: 3,
                block_hash: H256::from([8; 32]),
                votes_bundle_rlp: bundle.clone(),
            },
        )
        .unwrap();
    storage
        .commit_write_batch_with_sync(cursor_batch, false)
        .unwrap();

    let runtime = PbftVoteAdmissionRuntime::restore_from_storage(&storage).unwrap();

    assert_eq!(runtime.verified_votes().size(), 1);
    assert_eq!(runtime.weighted_payloads(), vec![weighted.clone()]);
    assert!(runtime.replay_contains(weighted.hash));
    assert_eq!(
        runtime.reward_vote_cursor(),
        Some(RewardVoteCursor {
            period: 12,
            round: 2,
            step: 3,
            block_hash: H256::from([8; 32]),
        })
    );

    drop(runtime);
    drop(storage);
    let reopened = Storage::new(Config::new(path.clone())).unwrap();
    let restored = PbftVoteAdmissionRuntime::restore_from_storage(&reopened).unwrap();
    assert_eq!(
        restored.reward_vote_cursor(),
        Some(RewardVoteCursor {
            period: 12,
            round: 2,
            step: 3,
            block_hash: H256::from([8; 32]),
        })
    );
    assert_eq!(
        restored.current_reward_vote_payloads().unwrap(),
        vec![weighted]
    );
    drop(reopened);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn restart_keeps_finalized_reward_cursor_after_newer_cert_progress_overwrite() {
    use crate::pbft_vote_storage::{
        PbftTwoTPlusOneVoteBundle, PbftVoteProgressPersistenceWrite, persist_pbft_vote_progress,
    };

    let path = crate::test_paths::new_path("rustaxa_finalized_reward_cursor_crash_window");
    let storage = Storage::new(Config::new(path.clone())).unwrap();
    let finalized_block = write_finalized_pbft_block(&storage, 12);
    let finalized_vote = build_weighted_pbft_vote_payload(
        &vote_rlp_for(finalized_block.0, 12, 2, 3, NODE_SECRET),
        7,
    )
    .unwrap();
    let finalized_bundle =
        build_weighted_pbft_vote_bundle(std::slice::from_ref(&finalized_vote)).unwrap();
    storage
        .pbft()
        .replace_two_t_plus_one_votes(1, &finalized_bundle)
        .unwrap();
    write_legacy_pbft_head(&storage, 12, finalized_block);
    drop(storage);

    let migrated_storage = Storage::new(Config::new(path.clone())).unwrap();
    let migrated = PbftVoteAdmissionRuntime::restore_from_storage(&migrated_storage).unwrap();
    assert_eq!(
        migrated.reward_vote_cursor(),
        Some(RewardVoteCursor {
            period: 12,
            round: 2,
            step: 3,
            block_hash: finalized_block,
        })
    );
    assert_eq!(
        migrated.current_reward_vote_payloads().unwrap(),
        vec![finalized_vote.clone()]
    );
    assert!(
        migrated_storage
            .pbft()
            .finalized_reward_vote_cursor()
            .unwrap()
            .is_some()
    );
    drop(migrated);
    drop(migrated_storage);

    let storage = Storage::new(Config::new(path.clone())).unwrap();

    let newer_vote =
        build_weighted_pbft_vote_payload(&vote_rlp_for([22; 32], 13, 1, 3, NODE_SECRET_TWO), 7)
            .unwrap();
    let newer_bundle = build_weighted_pbft_vote_bundle(std::slice::from_ref(&newer_vote)).unwrap();
    let persisted = persist_pbft_vote_progress(
        &storage,
        PbftVoteProgressPersistenceWrite {
            extra_reward_vote: None,
            two_t_plus_one_bundle: Some(PbftTwoTPlusOneVoteBundle {
                kind: 1,
                period: 13,
                round: 1,
                step: 3,
                block_hash: H256::from([22; 32]),
                votes_bundle_rlp: newer_bundle,
            }),
        },
    )
    .unwrap();
    assert_eq!(persisted.status.as_u8(), 0);

    drop(storage);
    let reopened = Storage::new(Config::new(path.clone())).unwrap();
    let restored = PbftVoteAdmissionRuntime::restore_from_storage(&reopened).unwrap();
    assert_eq!(
        restored.reward_vote_cursor(),
        Some(RewardVoteCursor {
            period: 12,
            round: 2,
            step: 3,
            block_hash: finalized_block,
        })
    );
    assert_eq!(
        restored.current_reward_vote_payloads().unwrap(),
        vec![finalized_vote.clone()]
    );
    let selection = restored
        .select_reward_vote_payloads(13, vec![finalized_vote.hash])
        .unwrap();
    assert!(selection.accepted);
    assert_eq!(selection.selected_records, vec![finalized_vote]);

    drop(restored);
    drop(reopened);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn upstream_finalization_replaces_a_cached_reward_cursor_on_reopen() {
    let path = crate::test_paths::new_path("rustaxa_reward_cursor_upstream_advance");
    for period in [12, 13] {
        let storage = Storage::new(Config::new(path.clone())).unwrap();
        let hash = write_finalized_pbft_block(&storage, period);
        let vote =
            build_weighted_pbft_vote_payload(&vote_rlp_for(hash.0, period, 1, 3, NODE_SECRET), 7)
                .unwrap();
        let bundle = build_weighted_pbft_vote_bundle(std::slice::from_ref(&vote)).unwrap();
        write_legacy_pbft_head(&storage, period, hash);
        storage
            .pbft()
            .replace_two_t_plus_one_votes(1, &bundle)
            .unwrap();
        drop(storage);
        let reopened = Storage::open_existing(Config::new(path.clone())).unwrap();
        PbftVoteAdmissionRuntime::ensure_finalized_reward_cursor(&reopened).unwrap();
        let restored = PbftVoteAdmissionRuntime::restore_from_storage(&reopened).unwrap();
        assert_eq!(restored.current_reward_vote_payloads().unwrap(), vec![vote]);
        let cached = reopened
            .pbft()
            .finalized_reward_vote_cursor()
            .unwrap()
            .unwrap();
        assert_eq!(
            (cached.period, cached.block_hash, cached.votes_bundle_rlp),
            (period, hash, bundle)
        );
    }
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn legacy_reward_cursor_bootstrap_rejects_newer_unfinalized_cert_bundle() {
    let path = crate::test_paths::new_path("rustaxa_legacy_reward_cursor_newer_cert");
    let storage = Storage::new(Config::new(path.clone())).unwrap();
    let finalized_block = write_finalized_pbft_block(&storage, 12);
    write_legacy_pbft_head(&storage, 12, finalized_block);
    let newer = build_weighted_pbft_vote_payload(&vote_rlp_for([23; 32], 13, 1, 3, NODE_SECRET), 7)
        .unwrap();
    storage
        .pbft()
        .replace_two_t_plus_one_votes(1, &build_weighted_pbft_vote_bundle(&[newer]).unwrap())
        .unwrap();

    let error = PbftVoteAdmissionRuntime::restore_from_storage(&storage)
        .unwrap_err()
        .to_string();
    assert!(error.contains("does not match finalized PBFT head"));
    assert!(
        storage
            .pbft()
            .finalized_reward_vote_cursor()
            .unwrap()
            .is_none()
    );

    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn legacy_reward_cursor_bootstrap_rejects_embedded_pbft_period_mismatch() {
    let path = crate::test_paths::new_path("rustaxa_legacy_reward_cursor_embedded_period");
    let storage = Storage::new(Config::new(path.clone())).unwrap();
    let block_hash = write_mapped_pbft_block(&storage, 11, 12);
    write_legacy_pbft_head(&storage, 12, block_hash);
    let vote =
        build_weighted_pbft_vote_payload(&vote_rlp_for(block_hash.0, 12, 2, 3, NODE_SECRET), 7)
            .unwrap();
    storage
        .pbft()
        .replace_two_t_plus_one_votes(1, &build_weighted_pbft_vote_bundle(&[vote]).unwrap())
        .unwrap();

    let error = PbftVoteAdmissionRuntime::restore_from_storage(&storage)
        .unwrap_err()
        .to_string();
    assert!(error.contains("embedded period mismatch"));
    assert!(
        storage
            .pbft()
            .finalized_reward_vote_cursor()
            .unwrap()
            .is_none()
    );

    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn legacy_reward_cursor_bootstrap_rejects_nonempty_head_without_cert_bundle() {
    let path = crate::test_paths::new_path("rustaxa_legacy_reward_cursor_missing_cert");
    let storage = Storage::new(Config::new(path.clone())).unwrap();
    let finalized_block = write_finalized_pbft_block(&storage, 12);
    write_legacy_pbft_head(&storage, 12, finalized_block);

    let error = PbftVoteAdmissionRuntime::restore_from_storage(&storage)
        .unwrap_err()
        .to_string();
    assert!(error.contains("finalized PBFT head has no cert bundle"));

    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn legacy_reward_cursor_bootstrap_rejects_malformed_cert_bundle() {
    let path = crate::test_paths::new_path("rustaxa_legacy_reward_cursor_malformed_cert");
    let storage = Storage::new(Config::new(path.clone())).unwrap();
    let finalized_block = write_finalized_pbft_block(&storage, 12);
    write_legacy_pbft_head(&storage, 12, finalized_block);
    storage
        .pbft()
        .replace_two_t_plus_one_votes(1, &[0x01])
        .unwrap();

    assert!(PbftVoteAdmissionRuntime::restore_from_storage(&storage).is_err());
    assert!(
        storage
            .pbft()
            .finalized_reward_vote_cursor()
            .unwrap()
            .is_none()
    );

    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn runtime_rejects_malformed_persisted_vote() {
    let path = crate::test_paths::new_path("rustaxa_verified_votes_bad_restore");
    let storage = Storage::new(Config::new(path.clone())).unwrap();
    storage
        .pbft()
        .write_own_verified_vote(H256::from_low_u64_be(1), &[0x01])
        .unwrap();

    assert!(PbftVoteAdmissionRuntime::restore_from_storage(&storage).is_err());

    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn runtime_rejects_own_vote_payload_whose_hash_does_not_match_key() {
    let path = crate::test_paths::new_path("rustaxa_verified_votes_hash_mismatch_restore");
    let storage = Storage::new(Config::new(path.clone())).unwrap();
    let weighted = build_weighted_pbft_vote_payload(&vote_rlp([9; 32], 3), 7).unwrap();
    let wrong_hash = H256::from_low_u64_be(99);
    assert_ne!(wrong_hash, weighted.hash);
    storage
        .pbft()
        .write_own_verified_vote(wrong_hash, &weighted.vote_rlp)
        .unwrap();

    assert!(PbftVoteAdmissionRuntime::restore_from_storage(&storage).is_err());

    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn runtime_rejects_extra_reward_payload_whose_hash_does_not_match_key() {
    let path = crate::test_paths::new_path("rustaxa_extra_reward_hash_mismatch_restore");
    let storage = Storage::new(Config::new(path.clone())).unwrap();
    let weighted = build_weighted_pbft_vote_payload(&vote_rlp([10; 32], 3), 7).unwrap();
    let wrong_hash = H256::from_low_u64_be(100);
    assert_ne!(wrong_hash, weighted.hash);
    storage
        .pbft()
        .write_extra_reward_vote(wrong_hash, &weighted.vote_rlp)
        .unwrap();

    assert!(PbftVoteAdmissionRuntime::restore_from_storage(&storage).is_err());

    drop(storage);
    let _ = std::fs::remove_dir_all(path);
}
