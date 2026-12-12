//! Fixtures for PBFT admission, voting, sync and finalization service tests.

mod execution_guard;
mod slashing;
mod sync_cert_bundle;
mod sync_ingress;
mod sync_support;
use sync_support::{
    advance_sync_admission_to_pillar, advance_sync_admission_to_reward_votes,
    advance_sync_admission_to_transactions, report_sync_admission_transactions_for_test,
    signed_period_one_sync_packet, signed_period_two_sync_packet, sync_final_chain_admission_fact,
    sync_pillar_admission_fact, sync_transaction_admission_fact,
};
mod block_support;
use block_support::{
    candidate_dag_block_rlp, candidate_dag_block_rlp_at_level, composed_block_validation_candidate,
    composed_block_validation_fact, dag_service, dynamic_lambda_fact, native_proposal_fact,
    pbft_block_rlp, pbft_block_rlp_with_pivot, period_data_with_pbft_block,
    proposed_admission_block_rlp, proposed_admission_block_rlp_with_shape,
};
mod final_chain_support;
use final_chain_support::{
    final_chain_with_pillar_voters, final_chain_with_pillar_voters_and_delay,
    final_chain_with_vote_validator, final_chain_with_vote_validator_and_account,
    final_chain_with_vote_validator_and_delay, final_chain_with_vote_validators_and_delay,
    generated_vote_at_period, invalid_signature_vote, pillar_current_data,
    proposer_sortition_request, service_with_test_chain, signed_pillar_vote, vote_event_flags,
    vote_input, vote_progress_context, vote_validation_request, voter_from_secret,
};
mod diagnostics;
mod dpos_threshold;
mod finalization_support;
mod network_vote_retry;
mod section6_vote_vectors;
mod sortition;
mod vote_admission;
mod vote_signing;
use finalization_support::{
    install_finalization_executor, reward_finalization_start_request, seed_reward_cert_votes,
    service_finalization_intent,
};
mod block_validation;
mod candidate_dag;
mod chain;
mod finalization_advancement;
mod finalization_plan;
mod finalization_reward_votes;
mod finalized_order;
mod lifecycle;
mod pillar;
mod proposal_admission;
mod proposal_selection;
mod restoration;
mod runtime_session;
mod sync_admission;
mod sync_pillar;
mod sync_queue;
mod sync_rewards;
mod sync_transactions;

use super::*;

use crate::dag::{DagManagerBlock, dag_manager_block_from_rlp, save_dag_block_to_storage};

use crate::dag_service::DagServiceConfig;

use crate::dag_transaction_service::{DagTransactionService, DagTransactionServiceConfig};

use crate::gas_pricer::GasPricerConfig;

use crate::network_api::{
    NETWORK_INGRESS_STATUS_PILLAR_VOTES_INACTIVE, NETWORK_INGRESS_STATUS_PILLAR_VOTES_NO_DATA,
    NetworkGetPillarVotesBundlePacketRequest, NetworkPbftNextVotesBundleRequest,
};

use crate::pbft::chain::{PbftBlockValidation, PbftChainHead};

use crate::pbft_thresholds::PbftTwoTPlusOneThresholdStatus;

use crate::pbft_vote_event::PbftVoteEventFactFlags;

use crate::pbft_vote_generation::{
    PbftVoteGenerationInput, PbftVoteGenerationStatus, generate_pbft_vote,
};

use crate::pbft::vote_progress::PbftVoteProgressContext;

use crate::pbft_vote_validation::{
    PbftProposerSortitionRequest, PbftProposerSortitionStatus, PbftVoteValidationExternalFacts,
    PbftVoteValidationStatus, validate_canonical_pbft_vote,
};

use crate::pbft::period_data_queue::PeriodDataQueueEntryRef;

use crate::sortition::{SortitionConfig, SortitionParams, VdfParams, VrfParams};

use crate::transaction_service::TransactionServiceConfig;

use crate::verified_votes::PbftVoteType;

use ethereum_types::{H160, H256, U256};

use k256::ecdsa::SigningKey;

use rlp::{Rlp, RlpStream};

use rustaxa_storage::{Column, Config};

use rustaxa_types::codec::rlp::pbft::SignedPbftBlockRlp;

use rustaxa_types::pbft::PbftBlockLink;

use rustaxa_types::pillar::{
    CurrentPillarBlockDataDb, PillarBlock, PillarVote, ValidatorVoteCount,
};

use rustaxa_vdf::vrf;

use std::convert::TryFrom;

use std::path::PathBuf;

use std::sync::atomic::Ordering;

use std::thread;

use tiny_keccak::{Hasher, Keccak};

const NODE_SECRET: [u8; 32] = [0x35; 32];

const NODE_SECRET_TWO: [u8; 32] = [0x42; 32];

const NODE_SECRET_ZERO_STAKE: [u8; 32] = [0x55; 32];

const VRF_SECRET: [u8; 64] = [
    0x90, 0xf5, 0x9a, 0x7e, 0xe7, 0xa3, 0x92, 0xc8, 0x11, 0xc5, 0xd2, 0x99, 0xb5, 0x57, 0xa4, 0xe0,
    0x9e, 0x61, 0x0d, 0xe7, 0xd1, 0x09, 0xd6, 0xb3, 0xfc, 0xb1, 0x9a, 0xb8, 0xd5, 0x1c, 0x9a, 0x0d,
    0x93, 0x1f, 0x5e, 0x7d, 0xb0, 0x7c, 0x99, 0x69, 0xe4, 0x38, 0xdb, 0x7e, 0x28, 0x7e, 0xab, 0xba,
    0xac, 0xa4, 0x9c, 0xa4, 0x14, 0xf5, 0xf3, 0xa4, 0x02, 0xea, 0x69, 0x97, 0xad, 0xe4, 0x00, 0x81,
];

fn temp_storage(name: &str) -> (PathBuf, Arc<Storage>) {
    let path = crate::test_paths::new_path(name);
    let storage = Arc::new(Storage::new(Config::new(path.clone())).expect("storage opens"));
    (path, storage)
}

pub(crate) fn config(cacti_block: u64) -> PbftServiceConfig {
    PbftServiceConfig {
        genesis_lambda_ms: 100,
        cacti_lambda_max_ms: 1_500,
        cacti_lambda_default_ms: 500,
        cacti_block,
        max_exponential_lambda_ms: 60_000,
        max_steps: 13,
        deadline_ms: 1_000,
        block_propagation_ms: None,
        polling_interval_ms: 100,
        report_malicious_behaviour: true,
        magnolia_activation_period: 0,
        ficus_activation_period: 10,
        pillar_blocks_interval: 10,
        sync_level_size: 10,
        deep_syncing_threshold: 5,
        is_light_node: false,
        light_node_history: 0,
        network_identity: crate::network_api::NetworkNodeIdentity::default(),
        committee_size: 1,
        number_of_proposers: 1,
        dag_blocks_size: 50,
        ghost_path_move_back: 0,
        node_version: (0, 0, 0, 0),
        node_version_suffix: b"T".to_vec(),
        default_pbft_gas_limit: 1_000_000,
        cornus_activation_period: u64::MAX,
        cornus_pbft_gas_limit: 1_000_000,
        process_synced_policy: PbftProcessSyncedPolicy {
            chain_id: 2999,
            lambda_min_ms: 500,
            lambda_change_interval: 10,
            lambda_change_ms: 10,
            consensus_delay_ms: 400,
            dpos_blocks_per_year: 500,
            recently_finalized_factor: 3,
        },
    }
}
