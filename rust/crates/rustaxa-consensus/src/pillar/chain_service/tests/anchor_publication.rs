//! Checks generation and capacity boundaries for persisted anchors and tokens.

use super::*;

#[test]
fn finalization_tokens_are_monotonic_reused_and_generation_scoped() {
    let service =
        PillarChainService::restore(temp_storage("pillar_owner_tokens")).expect("restore");
    let mut state = service.lock(false).expect("lock");
    let first = PillarBlockFinalizationPreparation {
        anchor_generation: 0,
        prepared_pillar_block_period: 10,
        prepared_pillar_block_rlp: vec![0xc0],
        matching_vote_cleanup_min_period: 11,
        should_emit: true,
    };
    assert_eq!(
        state
            .retain_finalization_preparation(first.clone())
            .expect("first token"),
        1
    );
    assert_eq!(
        state
            .retain_finalization_preparation(first)
            .expect("reused token"),
        1
    );
    assert_eq!(
        state
            .retain_finalization_preparation(PillarBlockFinalizationPreparation {
                anchor_generation: 1,
                prepared_pillar_block_period: 20,
                prepared_pillar_block_rlp: vec![0xc1, 0x80],
                matching_vote_cleanup_min_period: 21,
                should_emit: false,
            })
            .expect("next generation token"),
        2
    );
    let preparations = state
        .pillar_block_finalization_preparations
        .lock()
        .expect("registry");
    assert_eq!(preparations.len(), 1);
    assert!(preparations.contains_key(&2));
}

#[test]
fn finalization_preparation_capacity_evicts_the_lowest_token() {
    let service =
        PillarChainService::restore(temp_storage("pillar_owner_token_capacity")).expect("restore");
    let mut state = service.lock(false).expect("lock");
    for period in 1..=MAX_PILLAR_BLOCK_FINALIZATION_PREPARATIONS as u64 {
        let token = state
            .retain_finalization_preparation(PillarBlockFinalizationPreparation {
                anchor_generation: 0,
                prepared_pillar_block_period: period,
                prepared_pillar_block_rlp: vec![period as u8],
                matching_vote_cleanup_min_period: period + 1,
                should_emit: true,
            })
            .expect("bounded preparation");
        assert_eq!(token, period);
    }

    let replacement = state
        .retain_finalization_preparation(PillarBlockFinalizationPreparation {
            anchor_generation: 0,
            prepared_pillar_block_period: 17,
            prepared_pillar_block_rlp: vec![17],
            matching_vote_cleanup_min_period: 18,
            should_emit: false,
        })
        .expect("replacement preparation");
    assert_eq!(replacement, 17);

    let preparations = state
        .pillar_block_finalization_preparations
        .lock()
        .expect("registry");
    assert_eq!(
        preparations.len(),
        MAX_PILLAR_BLOCK_FINALIZATION_PREPARATIONS
    );
    assert!(!preparations.contains_key(&1));
    assert!(preparations.contains_key(&17));
}

#[test]
fn current_anchor_apply_increments_generation_and_restore_resets_process_generation() {
    let storage = temp_storage("pillar_owner_generation");
    let service = PillarChainService::restore(storage.clone()).expect("restore");
    let current = CurrentPillarBlockDataDb {
        pillar_block: PillarBlock {
            period: 7,
            state_root: H256::from_low_u64_be(1),
            previous_pillar_block_hash: H256::zero(),
            bridge_root: H256::from_low_u64_be(2),
            epoch: 3.into(),
            validator_vote_count_changes: Vec::new(),
        },
        vote_counts: Vec::new(),
    }
    .encode_rlp();

    {
        let state = service.lock(false).expect("lock");
        state
            .apply_current_block_data(current.clone(), 0)
            .expect("first generation apply");
        assert_eq!(state.anchor_generation().expect("generation"), 1);
        assert_eq!(
            state
                .apply_current_block_data(current.clone(), 0)
                .expect_err("stale generation")
                .to_string(),
            "PILLAR_BLOCK_CREATION_STALE_ANCHOR"
        );
        assert_eq!(state.anchor_generation().expect("generation"), 1);
    }

    let restored = PillarChainService::restore(storage).expect("restart restore");
    let state = restored.lock(false).expect("restored lock");
    let snapshot = state.current_anchor.read().expect("restored snapshot");
    assert_eq!(snapshot.generation, 0);
    assert_eq!(snapshot.anchor.expect("anchor").period, 7);
    assert_eq!(snapshot.current_data_rlp, current);
}

#[test]
fn malformed_apply_current_data_preserves_durable_and_snapshot_state() {
    let storage = temp_storage("pillar_owner_malformed_apply_unchanged");
    let service = PillarChainService::restore(storage.clone()).expect("restore");
    service.complete_bootstrap().expect("ready");
    let current = current_data(pillar_block(41, H256::from_low_u64_be(10)), Vec::new());
    service
        .apply_planned_current_block_data(current.clone(), 0)
        .expect("valid apply");

    let before = {
        let state = service.lock(false).expect("lock");
        let snapshot = state.current_anchor.read().expect("snapshot read");
        (
            state.anchor_generation().expect("generation"),
            snapshot.anchor,
            snapshot.current_data_rlp.clone(),
        )
    };

    assert!(
        service
            .apply_planned_current_block_data(vec![0xc1, 0x01], before.0)
            .is_err()
    );

    let after = {
        let state = service.lock(false).expect("lock");
        let snapshot = state.current_anchor.read().expect("snapshot read");
        (
            state.anchor_generation().expect("generation"),
            snapshot.anchor,
            snapshot.current_data_rlp.clone(),
        )
    };
    assert_eq!(before.0, after.0);
    assert_eq!(before.1, after.1);
    assert_eq!(before.2, after.2);
    assert_eq!(
        load_current_pillar_block_data_storage(storage.as_ref()).expect("durable current"),
        current
    );
}
