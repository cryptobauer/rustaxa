//! Manager fixtures for restart, tick ordering and finalization tests.

mod finalization_support;
use finalization_support::{
    BlockingRewardVoteResetStagePort, FinalizedTransactionStatusStub, RewardVoteResetStageStub,
    commit_reward_votes_reset_generation, empty_finalization_cleanup, finalization_dag_block_rlp,
    finalization_period_data, finalization_sortition_services,
    finalization_sortition_services_from_storage, finalization_sortition_services_with_interval,
    finalization_sortition_write_set, finalization_start_plan, install_owned_finalization_runtime,
    install_reward_votes_reset_runtime, install_sortition_commit_runtime,
    install_transaction_status_runtime, reward_vote_cursor_commit_stub, unique_temp_dir,
};
mod block_validation;
mod broadcast;
mod finalization_drain;
mod finalization_fresh;
mod finalization_leaf;
mod finalization_resume;
mod finalization_reward_votes;
mod finalization_sortition;
mod finalization_transactions;
mod leader;
mod period_advance;
mod proposal;
mod runtime_state;
mod startup;
mod startup_replay;
mod state_action;
mod storage;
mod tick;
mod transition;

use super::*;

fn empty_candidate_dag_payload(
    period: u64,
) -> crate::dag_service::DagRuntimeNonFinalizedSyncPayload {
    crate::dag_service::DagRuntimeNonFinalizedSyncPayload {
        period,
        storage: crate::dag::DagNonFinalizedSyncStoragePayload {
            blocks: Vec::new(),
            transactions: Vec::new(),
        },
    }
}

use crate::dag::{DagManagerBlock, save_dag_block_to_storage};

use crate::dag_service::DagServiceConfig;

use crate::dag_transaction_service::{
    DagTransactionService, DagTransactionServiceConfig,
    DagTransactionSortitionFinalizationCommitRequest,
};

use crate::gas_pricer::GasPricerConfig;

use crate::pbft::finalization::{
    PbftFinalizationAnchor, PbftFinalizationCleanupIntent, PbftFinalizationPlan,
    PbftFinalizationPositionedHash, PbftFinalizationRuntimeAction, PbftFinalizationRuntimePlan,
    PbftFinalizationRuntimeStatus, PbftFinalizationStatus, PbftFinalizationStorageWriteIntent,
    PbftFinalizationStorageWriteStage, start_pbft_finalization_runtime,
};

use crate::sortition::{SortitionConfig, SortitionParams, VdfParams, VrfParams};

use crate::transaction_service::TransactionServiceConfig;

use ethereum_types::U256;

use rustaxa_storage::{Config, Storage};

use std::path::PathBuf;

use std::sync::Mutex;

fn fact(state: PbftManagerRuntimeStateCode) -> PbftManagerRuntimeTickFact {
    PbftManagerRuntimeTickFact {
        tick_id: 42,
        state,
        period: 10,
        round: 2,
        step: 3,
        network_available: true,
        network_pbft_syncing: false,
        has_eligible_wallet: true,
        polling_interval_ms: 100,
    }
}

fn report(cursor: u32, action: PbftManagerRuntimeAction) -> PbftManagerRuntimeActionReport {
    PbftManagerRuntimeActionReport {
        cursor,
        action,
        success: true,
        result: PbftManagerRuntimeActionResultCode::StateActionDone,
        go_finish_state: false,
        loop_back_finish_state: false,
        has_eligible_wallet: true,
        has_new_round: false,
        new_round: 0,
        error_code: String::new(),
    }
}

fn state_fact(state: PbftManagerRuntimeStateCode) -> PbftManagerStateActionFact {
    PbftManagerStateActionFact {
        state,
        period: 10,
        round: 2,
        step: 3,
        elapsed_round_ms: 250,
        elapsed_finish_poll_ms: 0,
        deadline_ms: 1_000,
        current_round_lambda_ms: 100,
        polling_interval_ms: 100,
        has_previous_round_next_null: false,
        has_previous_round_next_value: false,
        previous_round_next_value_hash: [0x11; 32],
        has_current_round_soft_value: false,
        current_round_soft_value_hash: [0x22; 32],
        has_cert_voted_block: false,
        cert_voted_block_hash: [0x33; 32],
        already_next_voted_value: false,
        already_next_voted_null: false,
    }
}

fn transition_fact(kind: PbftManagerTransitionKind) -> PbftManagerTransitionFact {
    PbftManagerTransitionFact {
        kind,
        period: 10,
        round: 2,
        step: 3,
        target_round: 4,
        current_round_lambda_ms: 100,
        target_round_lambda_ms: 400,
        default_lambda_ms: 100,
        max_exponential_lambda_ms: 60_000,
        max_steps: 13,
        network_next_voting_step: 0,
        deadline_ms: 1_000,
        polling_interval_ms: 100,
        next_step_time_ms: 900,
        cacti_hardfork: true,
        has_cert_voted_block: true,
        executed_pbft_block: true,
    }
}

fn startup_fact(round: u64, step: u64) -> PbftManagerStartupRestoreFact {
    PbftManagerStartupRestoreFact {
        current_period: 10,
        persisted_round: round,
        persisted_step: step,
        cacti_active_at_chain_size: true,
        rounds_count_dynamic_lambda: 7,
        persisted_dynamic_lambda_ms: 1_500,
        genesis_lambda_ms: 100,
        cacti_lambda_max_ms: 1_500,
        cacti_lambda_default_ms: 500,
        executed_pbft_block: true,
        already_next_voted_value: true,
        already_next_voted_null: false,
    }
}

fn storage_startup_fact() -> PbftManagerStorageStartupFact {
    PbftManagerStorageStartupFact {
        current_period: 10,
        cacti_active_at_chain_size: false,
        genesis_lambda_ms: 1_000,
        cacti_lambda_max_ms: 1_500,
        cacti_lambda_default_ms: 500,
        cacti_block: 1,
        max_exponential_lambda_ms: 60_000,
        max_steps: 13,
        deadline_ms: 1_000,
        polling_interval_ms: 100,
    }
}

fn proposal_fact() -> PbftManagerProposalInitialFact {
    PbftManagerProposalInitialFact {
        period: 10,
        round: 2,
        previous_pbft_block_hash: H256::from_low_u64_be(100),
        last_period_dag_anchor_hash: H256::from_low_u64_be(1),
        dag_genesis_hash: H256::from_low_u64_be(1),
        dag_blocks_size: 10,
        ghost_path_move_back: 0,
        pbft_gas_limit: 100,
        extra_data_required: false,
        extra_data_available: false,
        final_chain_hash_valid: true,
        final_chain_hash: H256::from_low_u64_be(200),
        wallets: vec![
            PbftManagerProposalWalletFact {
                wallet_index: 0,
                dpos_eligible: false,
                sortition_valid: true,
            },
            PbftManagerProposalWalletFact {
                wallet_index: 1,
                dpos_eligible: true,
                sortition_valid: false,
            },
            PbftManagerProposalWalletFact {
                wallet_index: 2,
                dpos_eligible: true,
                sortition_valid: true,
            },
        ],
        ghost_path: vec![
            H256::from_low_u64_be(1),
            H256::from_low_u64_be(2),
            H256::from_low_u64_be(3),
        ],
        has_non_finalized_fallback: false,
        non_finalized_fallback_hash: H256::zero(),
    }
}

fn dag_block(hash: u64, gas_estimation: u64) -> PbftManagerProposalDagBlockFact {
    PbftManagerProposalDagBlockFact {
        hash: H256::from_low_u64_be(hash),
        gas_estimation,
    }
}

fn proposal_report(
    anchor: u64,
    blocks: Vec<PbftManagerProposalDagBlockFact>,
) -> PbftManagerProposalDagOrderReport {
    PbftManagerProposalDagOrderReport {
        anchor_hash: H256::from_low_u64_be(anchor),
        dag_blocks: blocks,
        order_available: true,
    }
}

fn broadcast_fact(round_elapsed_ms: u64, period_elapsed_ms: u64) -> PbftManagerBroadcastFact {
    PbftManagerBroadcastFact {
        round_elapsed_ms,
        period_elapsed_ms,
        current_round_lambda_ms: 100,
        broadcast_lambda_threshold: 20,
        rebroadcast_lambda_threshold: 60,
        broadcast_votes_counter: 1,
        rebroadcast_votes_counter: 1,
        broadcast_reward_votes_counter: 1,
        rebroadcast_reward_votes_counter: 1,
    }
}
