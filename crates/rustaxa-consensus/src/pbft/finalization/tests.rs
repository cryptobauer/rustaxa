//! Shares canonical pillar blocks, write plans and action reports across finalization tests.

use super::*;
use rustaxa_storage::{Config, Storage};
use std::path::PathBuf;

mod dynamic_lambda;
mod intent;
mod live_mutation;
mod pillar;
mod primary_write;
mod resume;
mod runtime;
mod sidecar_writes;

fn unique_temp_dir(name: &str) -> PathBuf {
    crate::test_paths::new_path(name)
}

fn hash(v: u64) -> H256 {
    H256::from_low_u64_be(v)
}

fn canonical_pillar_block(period: u64) -> Vec<u8> {
    rustaxa_types::pillar::PillarBlock {
        period,
        state_root: H256::from_low_u64_be(period.saturating_add(1)),
        previous_pillar_block_hash: H256::from_low_u64_be(period.saturating_sub(1)),
        bridge_root: H256::from_low_u64_be(period.saturating_add(2)),
        epoch: period.into(),
        validator_vote_count_changes: Vec::new(),
    }
    .encode_rlp()
}

fn storage_write_intent() -> PbftFinalizationStorageWriteIntent {
    PbftFinalizationStorageWriteIntent {
        persist_pbft_head: true,
        persist_period_data: true,
        reset_reward_votes: false,
        update_sortition_params: false,
        apply_dynamic_lambda_update: false,
        persist_period_lambda: false,
        persist_executed_pbft_status: false,
        process_pillar_block: false,
        pbft_block_hash: hash(99),
        pbft_head_hash: hash(88),
        block_period: 10,
        null_anchor: false,
        anchor_hash: H256::zero(),
        reward_vote_period: 10,
        reward_vote_round: 2,
        reward_vote_step: 5,
        reward_vote_block_hash: hash(99),
        period_lambda: 1_500,
        blocks_per_year: 1_000,
        rounds_count_dynamic_lambda: 0,
        dynamic_lambda: 0,
        executed_pbft_status: true,
        pbft_head_payload: vec![0xde, 0xad, 0xbe, 0xef],
        period_data_rlp: vec![0x82, 0x01, 0x02],
        dag_block_period_writes: vec![
            PbftFinalizationPositionedHash {
                hash: hash(1),
                position: 0,
            },
            PbftFinalizationPositionedHash {
                hash: hash(2),
                position: 1,
            },
        ],
        transaction_location_writes: vec![PbftFinalizationPositionedHash {
            hash: hash(3),
            position: 0,
        }],
    }
}

fn accepted_fact() -> PbftFinalizationIntentFact {
    PbftFinalizationIntentFact {
        block_hash: hash(99),
        pbft_head_hash: hash(88),
        block_period: 10,
        block_prev_hash: hash(42),
        chain_last_hash: hash(42),
        chain_last_period: 9,
        block_in_chain: false,
        pivot_dag_anchor_hash: hash(123),
        has_pillar_block: false,
        pillar_block_finalized: false,
        request_dynamic_lambda_update: true,
        cert_vote_count: 3,
        sample_cert_vote_block_hash: hash(99),
        sample_cert_vote_period: 10,
        sample_cert_vote_round: 2,
        sample_cert_vote_step: 5,
        block_lambda: 1_500,
        last_saved_period_lambda_found: false,
        last_saved_period_lambda: 0,
        dynamic_blocks_per_year: 1_000,
        rounds_count_dynamic_lambda: 0,
        dynamic_lambda: 1_490,
        dpos_blocks_per_year: 500,
        pbft_head_payload: br#"{"head":true}"#.to_vec(),
        period_data_rlp: vec![0xc0],
        ordered_dag_block_hashes: vec![hash(1), hash(2)],
        ordered_transaction_hashes: vec![hash(3), hash(4)],
        process_pillar_block_after_advance: false,
    }
}

fn dynamic_lambda_fact() -> PbftDynamicLambdaFact {
    PbftDynamicLambdaFact {
        dynamic_lambda_active: true,
        finalized_period: 20,
        finalized_round: 1,
        pre_adjust_rounds_count_dynamic_lambda: 9,
        pre_adjust_dynamic_lambda: 1_500,
        config: PbftDynamicLambdaConfig {
            cacti_block_num: 10,
            lambda_min: 500,
            lambda_max: 1_500,
            lambda_default: 2_000,
            lambda_change_interval: 10,
            lambda_change: 10,
            consensus_delay: 400,
            dpos_blocks_per_year: 500,
        },
    }
}

fn live_report(action: PbftFinalizationRuntimeAction) -> PbftFinalizationLiveMutationReport {
    PbftFinalizationLiveMutationReport {
        action,
        block_period: 10,
        pbft_block_hash: hash(99),
        anchor_hash: hash(123),
        dag_finalized_count: 0,
        finalized_transaction_count: 0,
        pbft_chain_size: 0,
        pbft_chain_head_hash: H256::zero(),
        pbft_chain_last_anchor_hash: H256::zero(),
        reward_votes_period: 10,
        reward_votes_round: 2,
        reward_votes_block_hash: hash(99),
        reward_votes_reset_provenance_valid: true,
        sortition_changed: false,
        sortition_change_period: 0,
        sortition_change_interval_efficiency: 0,
        sortition_change_threshold_upper: 0,
        sortition_current_threshold_upper: 0,
        sortition_params_changes_count: 0,
        rounds_count_dynamic_lambda: 0,
        dynamic_lambda: 1_490,
        executed_pbft_block: true,
        manager_period: 11,
        pillar_processed_period: 10,
        pillar_request_period: 5,
        anchor_dag_cache_count: 0,
        final_chain_dispatched: true,
        final_chain_blocks_per_year: 1_000,
        final_chain_last_block: 10,
    }
}
