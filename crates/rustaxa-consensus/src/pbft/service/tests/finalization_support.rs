//! Provides owned finalization, cursor, and reward vote fixtures.

use super::*;

fn cert_vote_rlp(block_hash: H256, period: u64, secret: [u8; 32]) -> Vec<u8> {
    generate_pbft_vote(PbftVoteGenerationInput {
        block_hash,
        vote_type: PbftVoteType::Cert,
        period,
        round: 2,
        step: 3,
        node_secret: secret,
        vrf_secret: VRF_SECRET,
        expected_voter: voter_from_secret(&secret).into(),
        expected_vrf_public_key: vrf::public_key_from_secret(&VRF_SECRET).unwrap(),
    })
    .unwrap()
    .vote_rlp
}

pub(super) fn seed_reward_cert_votes(
    service: &PbftService,
    block_hash: H256,
    period: u64,
) -> Vec<H256> {
    let mut vote_hashes = Vec::new();
    for secret in [NODE_SECRET, NODE_SECRET_TWO] {
        let vote_rlp = cert_vote_rlp(block_hash, period, secret);
        let validation = validate_canonical_pbft_vote(
            &vote_rlp,
            PbftVoteValidationExternalFacts {
                voter_dpos_ready: true,
                voter_dpos_vote_count: 40,
                total_dpos_ready: true,
                total_dpos_vote_count: 100,
                future_dpos_state: false,
                unknown_error: false,
                vrf_key_ready: true,
                has_vrf_key: true,
                vrf_public_key: vrf::public_key_from_secret(&VRF_SECRET).unwrap(),
                strict_vrf: true,
                committee_size: 100,
                number_of_proposers: 20,
                has_preverified_weight: false,
                preverified_weight: 0,
            },
        )
        .unwrap();
        service
            .verified_votes()
            .lock()
            .unwrap()
            .admit_validated_vote(
                &vote_rlp,
                &validation,
                PbftVoteEventFactFlags {
                    vote_already_known: false,
                    carries_proposed_block: true,
                    valid_stale_reward_vote: false,
                },
                PbftVoteProgressContext {
                    current_period: period,
                    current_round: 2,
                    max_future_period_delta: 0,
                    two_t_plus_one_threshold: Some(80),
                    require_proposed_block_sidecar: false,
                    slashing_enabled: true,
                },
            )
            .unwrap();
        vote_hashes.push(validation.vote_hash);
    }
    vote_hashes
}

pub(super) fn reward_finalization_start_request(
    block_hash: H256,
) -> PbftFinalizationExecutorStartRequest {
    use crate::pbft::finalization::{
        PbftFinalizationAnchor, PbftFinalizationCleanupIntent, PbftFinalizationPlan,
        PbftFinalizationStatus, PbftFinalizationStorageWriteIntent,
        PbftFinalizationStorageWriteStage,
    };
    use crate::pbft::manager::PbftFinalizationExecutorStartMode;

    PbftFinalizationExecutorStartRequest {
        plan: PbftFinalizationPlan {
            finalize_block: true,
            anchor: PbftFinalizationAnchor::Anchored,
            executed_pbft_block: false,
            cleanup: PbftFinalizationCleanupIntent {
                persist_pbft_block_metadata: true,
                reset_reward_votes: true,
                set_dag_block_order: false,
                update_sortition_params: false,
                update_finalized_transactions_status: false,
                update_pbft_chain: false,
                clear_anchor_dag_cache: false,
                finalize_final_chain: false,
                maybe_update_dynamic_lambda: false,
                advance_period: false,
                process_pillar_block: false,
            },
            storage_write_intent: PbftFinalizationStorageWriteIntent {
                persist_pbft_head: true,
                persist_period_data: false,
                reset_reward_votes: true,
                update_sortition_params: false,
                apply_dynamic_lambda_update: false,
                persist_period_lambda: false,
                persist_executed_pbft_status: false,
                process_pillar_block: false,
                pbft_block_hash: block_hash,
                pbft_head_hash: block_hash,
                block_period: 12,
                null_anchor: false,
                anchor_hash: H256::zero(),
                reward_vote_period: 12,
                reward_vote_round: 2,
                reward_vote_step: 3,
                reward_vote_block_hash: block_hash,
                period_lambda: 0,
                blocks_per_year: 0,
                rounds_count_dynamic_lambda: 0,
                dynamic_lambda: 0,
                executed_pbft_status: false,
                pbft_head_payload: vec![0xde, 0xad, 0xbe, 0xef],
                period_data_rlp: Vec::new(),
                dag_block_period_writes: Vec::new(),
                transaction_location_writes: Vec::new(),
            },
            status: PbftFinalizationStatus::Accepted,
        },
        mode: PbftFinalizationExecutorStartMode::Fresh {
            primary_stages: vec![PbftFinalizationStorageWriteStage::default()],
            sync: false,
        },
    }
}

pub(super) fn install_finalization_executor(
    service: &PbftService,
    block_period: u64,
    cleanup: crate::pbft::finalization::PbftFinalizationCleanupIntent,
    actions: Vec<crate::pbft::finalization::PbftFinalizationRuntimeAction>,
) {
    use crate::pbft::finalization::{
        PbftFinalizationAnchor, PbftFinalizationPlan, PbftFinalizationRuntimePlan,
        PbftFinalizationStatus, PbftFinalizationStorageWriteIntent,
        start_pbft_finalization_runtime,
    };

    let plan = PbftFinalizationPlan {
        finalize_block: true,
        anchor: PbftFinalizationAnchor::Anchored,
        executed_pbft_block: false,
        cleanup,
        storage_write_intent: PbftFinalizationStorageWriteIntent {
            persist_pbft_head: false,
            persist_period_data: false,
            reset_reward_votes: false,
            update_sortition_params: false,
            apply_dynamic_lambda_update: false,
            persist_period_lambda: false,
            persist_executed_pbft_status: false,
            process_pillar_block: false,
            pbft_block_hash: H256::repeat_byte(7),
            pbft_head_hash: H256::repeat_byte(8),
            block_period,
            null_anchor: false,
            anchor_hash: H256::repeat_byte(4),
            reward_vote_period: block_period,
            reward_vote_round: 2,
            reward_vote_step: 3,
            reward_vote_block_hash: H256::repeat_byte(7),
            period_lambda: 0,
            blocks_per_year: 777,
            rounds_count_dynamic_lambda: 0,
            dynamic_lambda: 0,
            executed_pbft_status: false,
            pbft_head_payload: Vec::new(),
            period_data_rlp: Vec::new(),
            dag_block_period_writes: Vec::new(),
            transaction_location_writes: Vec::new(),
        },
        status: PbftFinalizationStatus::Accepted,
    };
    let runtime_plan = PbftFinalizationRuntimePlan {
        finalize_block: true,
        status: PbftFinalizationStatus::Accepted,
        actions,
    };
    let mut manager = service.manager_state();
    manager.finalization_runtime_session = Some(start_pbft_finalization_runtime(&runtime_plan));
    manager.finalization_runtime_plan = Some(plan);
}

pub(super) fn service_finalization_intent(
    block_hash: H256,
    block_period: u64,
    block_prev_hash: H256,
    anchor_hash: H256,
) -> PbftFinalizationIntent {
    PbftFinalizationIntent {
        block_hash,
        block_period,
        block_prev_hash,
        pivot_dag_anchor_hash: anchor_hash,
        has_pillar_block: false,
        pillar_block_finalized: false,
        request_dynamic_lambda_update: false,
        cert_vote_count: 1,
        sample_cert_vote_block_hash: block_hash,
        sample_cert_vote_period: block_period,
        sample_cert_vote_round: 1,
        sample_cert_vote_step: 1,
        block_lambda: 1_500,
        last_saved_period_lambda_found: false,
        last_saved_period_lambda: 0,
        dynamic_blocks_per_year: 1_000,
        rounds_count_dynamic_lambda: 0,
        dynamic_lambda: 0,
        dpos_blocks_per_year: 500,
        period_data_rlp: vec![0xc0],
        ordered_dag_block_hashes: vec![H256::repeat_byte(1)],
        ordered_transaction_hashes: vec![H256::repeat_byte(2)],
        process_pillar_block_after_advance: false,
    }
}
