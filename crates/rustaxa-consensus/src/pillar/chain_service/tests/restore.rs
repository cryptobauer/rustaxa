//! Checks snapshot compatibility, startup readiness, and restoration errors.

use super::*;

#[test]
fn snapshot_decoder_accepts_empty_current_exact_and_successor_relationships() {
    assert!(decode_pillar_chain_snapshot(Vec::new(), Vec::new(), 0).is_ok());

    let current_without_latest = pillar_block(41, H256::from_low_u64_be(10));
    assert!(
        decode_pillar_chain_snapshot(
            current_data(current_without_latest, Vec::new()),
            Vec::new(),
            0,
        )
        .is_ok()
    );

    let exact = pillar_block(41, H256::from_low_u64_be(11));
    assert!(
        decode_pillar_chain_snapshot(
            current_data(exact.clone(), Vec::new()),
            exact.encode_rlp(),
            0,
        )
        .is_ok()
    );

    let latest = pillar_block(41, H256::from_low_u64_be(12));
    let successor = pillar_block(42, latest.hash());
    assert!(
        decode_pillar_chain_snapshot(current_data(successor, Vec::new()), latest.encode_rlp(), 0,)
            .is_ok()
    );

    let latest_before_gap = pillar_block(4, H256::from_low_u64_be(13));
    let current_after_gap = pillar_block(8, latest_before_gap.hash());
    assert!(
        decode_pillar_chain_snapshot(
            current_data(current_after_gap, Vec::new()),
            latest_before_gap.encode_rlp(),
            0,
        )
        .is_ok()
    );
}

#[test]
fn snapshot_decoder_rejects_invalid_latest_relationships() {
    let latest_ahead = pillar_block(42, H256::from_low_u64_be(10));
    let current_behind = pillar_block(41, H256::from_low_u64_be(1));
    assert!(
        decode_pillar_chain_snapshot(
            current_data(current_behind, Vec::new()),
            latest_ahead.encode_rlp(),
            0,
        )
        .expect_err("latest period ahead of current must fail")
        .to_string()
        .contains("PILLAR_ANCHOR_LATEST_AHEAD_OF_CURRENT")
    );

    let latest_same_period = pillar_block(41, H256::from_low_u64_be(10));
    let mismatched_current = pillar_block(41, H256::from_low_u64_be(12));
    assert!(
        decode_pillar_chain_snapshot(
            current_data(mismatched_current, Vec::new()),
            latest_same_period.encode_rlp(),
            0,
        )
        .expect_err("same-period hash mismatch must fail")
        .to_string()
        .contains("PILLAR_ANCHOR_CURRENT_LATEST_HASH_MISMATCH")
    );

    for current_period in [42, 43] {
        let latest = pillar_block(41, H256::from_low_u64_be(10));
        let bad_successor = pillar_block(current_period, H256::from_low_u64_be(12));
        assert!(
            decode_pillar_chain_snapshot(
                current_data(bad_successor, Vec::new()),
                latest.encode_rlp(),
                0,
            )
            .expect_err("successor with wrong previous hash must fail")
            .to_string()
            .contains("PILLAR_ANCHOR_BROKEN_SUCCESSOR_PREVIOUS_HASH")
        );
    }
}

#[test]
fn restore_rejects_malformed_persisted_current_data() {
    let storage = temp_storage("pillar_owner_restore_malformed_current");
    save_current_pillar_block_data_storage(storage.as_ref(), &[0xc1, 0x01])
        .expect("malformed current bytes should persist");
    let error = match PillarChainService::restore(storage) {
        Ok(_) => panic!("malformed current data must fail"),
        Err(error) => error,
    };
    assert!(
        error
            .to_string()
            .contains("restore current pillar anchor snapshot")
    );
}

#[test]
fn restore_rejects_malformed_latest_finalized_pillar_block() {
    let storage = temp_storage("pillar_owner_restore_malformed_latest");
    save_finalized_pillar_block_storage(storage.as_ref(), 42, &[0xc1, 0x01])
        .expect("malformed latest bytes should persist");
    let error = match PillarChainService::restore(storage) {
        Ok(_) => panic!("malformed latest block must fail"),
        Err(error) => error,
    };
    assert!(
        error
            .to_string()
            .contains("restore current pillar anchor snapshot")
    );
}

#[test]
fn restore_starts_pending_with_empty_generation_zero_snapshot() {
    let service =
        PillarChainService::restore(temp_storage("pillar_owner_restore")).expect("restore");

    assert!(!service.is_ready());
    assert!(service.lock(true).is_err());
    let state = service.lock(false).expect("startup lock");
    assert_eq!(state.anchor_generation().expect("generation"), 0);
    assert!(
        state
            .current_anchor
            .read()
            .expect("snapshot")
            .anchor
            .is_none()
    );
}

#[test]
fn clones_share_readiness_and_outer_lock_state() {
    let service = PillarChainService::restore(temp_storage("pillar_owner_clone")).expect("restore");
    let clone = service.clone();

    clone.mark_ready();
    assert!(service.is_ready());
    {
        let mut state = clone.lock(true).expect("clone lock");
        state.next_pillar_block_finalization_preparation_token = 41;
    }
    assert_eq!(
        service
            .lock(true)
            .expect("original lock")
            .next_pillar_block_finalization_preparation_token,
        41
    );
}

#[test]
fn live_tasks_require_ready_while_startup_bootstrap_accepts_pending() {
    let service =
        PillarChainService::restore(temp_storage("pillar_native_readiness")).expect("restore");

    assert_eq!(
        service
            .load_startup_bootstrap()
            .expect("pending startup load"),
        PillarChainStartupBootstrap {
            own_vote_rlp: Vec::new(),
            current_block_data_rlp: Vec::new(),
            latest_pillar_votes_period_data_rlp: Vec::new(),
        }
    );
    assert_eq!(
        service
            .consensus_threshold(10)
            .expect_err("live threshold must reject pending")
            .to_string(),
        "PBFT_SERVICE_PILLAR_UNAVAILABLE"
    );
    assert_eq!(
        service
            .latest_finalized_block_rlp()
            .expect_err("live latest query must reject pending")
            .to_string(),
        "PBFT_SERVICE_PILLAR_UNAVAILABLE"
    );
    for error in [
        service
            .apply_planned_current_block_data(Vec::new(), 0)
            .expect_err("live apply must reject pending"),
        service
            .apply_own_vote(vec![0xc0])
            .expect_err("live own vote must reject pending"),
        service
            .plan_current_anchor_decision(
                PillarCurrentAnchorDecisionRequest::SelectPreviousPeriod { pbft_period: 1 },
            )
            .expect_err("live anchor decision must reject pending"),
        service
            .plan_block_linkage(PillarBlockLinkageRequest {
                pillar_block_period: 0,
                pillar_block_previous_hash: H256::zero(),
                first_pillar_block_period: 0,
                pillar_blocks_interval: 1,
            })
            .expect_err("live linkage must reject pending"),
        service
            .plan_block_creation(
                PillarBlockCreationRequest {
                    pillar_block_period: 0,
                    state_root: H256::zero(),
                    bridge_root: H256::zero(),
                    bridge_epoch: H256::zero(),
                    first_pillar_block_period: 0,
                    pillar_blocks_interval: 1,
                },
                Vec::new(),
            )
            .expect_err("live creation must reject pending"),
        service
            .sample_anchor_generation()
            .expect_err("live generation sample must reject pending"),
    ] {
        assert_eq!(error.to_string(), "PBFT_SERVICE_PILLAR_UNAVAILABLE");
    }

    service.complete_bootstrap().expect("publish bootstrap");
    assert_eq!(service.consensus_threshold(10).expect("threshold"), 6);
}

#[test]
fn startup_bootstrap_derives_successor_period_from_restored_latest_block() {
    let storage = temp_storage("pillar_native_bootstrap");
    let latest = pillar_block(42, H256::from_low_u64_be(9));
    let current = current_data(latest.clone(), Vec::new());
    save_current_pillar_block_data_storage(storage.as_ref(), &current).expect("save current data");
    save_finalized_pillar_block_storage(storage.as_ref(), latest.period, &latest.encode_rlp())
        .expect("save latest");
    save_own_pillar_block_vote_storage(storage.as_ref(), &[0xc1, 0x01]).expect("save own vote");
    storage
        .period()
        .write(43, &[0xc1, 0x02])
        .expect("save successor period data");

    let service = PillarChainService::restore(storage).expect("restore");
    assert_eq!(
        service.load_startup_bootstrap().expect("bootstrap"),
        PillarChainStartupBootstrap {
            own_vote_rlp: vec![0xc1, 0x01],
            current_block_data_rlp: current,
            latest_pillar_votes_period_data_rlp: vec![0xc1, 0x02],
        }
    );
}
