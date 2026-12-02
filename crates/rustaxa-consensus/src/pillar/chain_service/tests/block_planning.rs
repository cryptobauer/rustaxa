//! Checks anchor observations, threshold state and block linkage.

use super::*;

#[test]
fn native_anchor_tasks_preserve_durable_generation_and_snapshot_semantics() {
    let storage = temp_storage("pillar_native_anchor_tasks");
    let service = PillarChainService::restore(storage.clone()).expect("restore");
    service.complete_bootstrap().expect("ready");
    let block = pillar_block(7, H256::zero());
    let data = current_data(block.clone(), Vec::new());

    service
        .apply_planned_current_block_data(data.clone(), 0)
        .expect("generation-bound apply");
    service
        .apply_own_vote(vec![0xc1, 0x04])
        .expect("own vote apply");
    assert_eq!(
        load_current_pillar_block_data_storage(storage.as_ref()).expect("durable current"),
        data
    );
    assert_eq!(
        load_own_pillar_block_vote_storage(storage.as_ref()).expect("durable own vote"),
        vec![0xc1, 0x04]
    );
    assert_eq!(
        service
            .apply_planned_current_block_data(current_data(block.clone(), Vec::new()), 0)
            .expect_err("stale apply")
            .to_string(),
        "PILLAR_BLOCK_CREATION_STALE_ANCHOR"
    );

    let decision = service
        .plan_current_anchor_decision(PillarCurrentAnchorDecisionRequest::ValidateCandidate {
            candidate_hash: Some(block.hash()),
        })
        .expect("anchor decision");
    assert!(decision.plan.selected);
    assert_eq!(decision.current_anchor.expect("anchor").period, 7);
    assert_eq!(decision.anchor_generation, 1);
    assert!(
        service
            .latest_finalized_block_rlp()
            .expect("latest bytes")
            .is_empty()
    );
}

#[test]
fn native_linkage_and_block_creation_use_restored_finalized_and_vote_count_state() {
    let storage = temp_storage("pillar_native_planning");
    let latest = pillar_block(10, H256::from_low_u64_be(9));
    let previous_counts = vec![
        PillarValidatorVoteCount {
            address: H160::from_low_u64_be(1),
            vote_count: 3,
        },
        PillarValidatorVoteCount {
            address: H160::from_low_u64_be(2),
            vote_count: 8,
        },
    ];
    save_current_pillar_block_data_storage(
        storage.as_ref(),
        &current_data(latest.clone(), previous_counts),
    )
    .expect("save current");
    save_finalized_pillar_block_storage(storage.as_ref(), 10, &latest.encode_rlp())
        .expect("save latest");
    let service = PillarChainService::restore(storage).expect("restore");
    service.complete_bootstrap().expect("ready");

    let linkage = service
        .plan_block_linkage(PillarBlockLinkageRequest {
            pillar_block_period: 20,
            pillar_block_previous_hash: latest.hash(),
            first_pillar_block_period: 10,
            pillar_blocks_interval: 10,
        })
        .expect("linkage");
    assert!(linkage.valid);
    assert_eq!(
        service.latest_finalized_block_rlp().expect("latest bytes"),
        latest.encode_rlp()
    );

    let request = PillarBlockCreationRequest {
        pillar_block_period: 20,
        state_root: H256::from_low_u64_be(0xa1),
        bridge_root: H256::from_low_u64_be(0xb2),
        bridge_epoch: H256::from_low_u64_be(0xc3),
        first_pillar_block_period: 10,
        pillar_blocks_interval: 10,
    };
    let current_counts = vec![
        PillarValidatorVoteCount {
            address: H160::from_low_u64_be(1),
            vote_count: 3,
        },
        PillarValidatorVoteCount {
            address: H160::from_low_u64_be(3),
            vote_count: 9,
        },
    ];
    let plan = service
        .plan_block_creation_for_generation(request, current_counts, 0)
        .expect("generation-bound plan");
    assert!(plan.creation.valid);
    assert_eq!(plan.creation.previous_pillar_block_hash, latest.hash());
    assert_eq!(plan.anchor_generation, 0);
    assert_eq!(plan.vote_count_changes.len(), 2);
    assert_eq!(plan.vote_count_changes[0].address, H160::from_low_u64_be(2));
    assert_eq!(plan.vote_count_changes[0].vote_count_change, -8);
    assert_eq!(plan.vote_count_changes[1].address, H160::from_low_u64_be(3));
    assert_eq!(plan.vote_count_changes[1].vote_count_change, 9);
    assert_eq!(
        service
            .plan_block_creation_for_generation(request, Vec::new(), 1)
            .expect_err("stale generation")
            .to_string(),
        "PILLAR_BLOCK_CREATION_STALE_ANCHOR"
    );
}
