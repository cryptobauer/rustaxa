//! Builds signed proposals and matching DAG and FinalChain state for leader selection.

use super::*;
use crate::{
    dag::{dag_manager_block_from_rlp, save_dag_block_to_storage},
    dag_service::DagServiceConfig,
    dag_transaction_service::{DagTransactionService, DagTransactionServiceConfig},
    gas_pricer::GasPricerConfig,
    pbft_service::PbftServiceConfig,
    pbft_vote_generation::{PbftVoteGenerationInput, generate_pbft_vote},
    pbft_vote_payload::build_weighted_pbft_vote_payload,
    sortition::{SortitionConfig, SortitionParams, VdfParams, VrfParams},
    transaction_service::TransactionServiceConfig,
    verified_votes::VerifiedVote,
};
use ethereum_types::{H160, U256};
use k256::ecdsa::SigningKey;
use k256::ecdsa::signature::hazmat::PrehashSigner;
use rlp::RlpStream;
use rustaxa_storage::{Config, Storage};
use rustaxa_types::{
    DposTokenAmount, GenesisDposConfig, GenesisValidator, GenesisValidatorMetadata,
    codec::rlp::pbft::SignedPbftBlockRlp, pbft::PbftBlockLink,
};
use std::time::Duration;
use std::{
    sync::{Arc, mpsc},
    thread,
};

const NODE_SECRET: [u8; 32] = [0x35; 32];
const NODE_SECRET_TWO: [u8; 32] = [0x42; 32];
const VRF_SECRET: [u8; 64] = [
    0x90, 0xf5, 0x9a, 0x7e, 0xe7, 0xa3, 0x92, 0xc8, 0x11, 0xc5, 0xd2, 0x99, 0xb5, 0x57, 0xa4, 0xe0,
    0x9e, 0x61, 0x0d, 0xe7, 0xd1, 0x09, 0xd6, 0xb3, 0xfc, 0xb1, 0x9a, 0xb8, 0xd5, 0x1c, 0x9a, 0x0d,
    0x93, 0x1f, 0x5e, 0x7d, 0xb0, 0x7c, 0x99, 0x69, 0xe4, 0x38, 0xdb, 0x7e, 0x28, 0x7e, 0xab, 0xba,
    0xac, 0xa4, 0x9c, 0xa4, 0x14, 0xf5, 0xf3, 0xa4, 0x02, 0xea, 0x69, 0x97, 0xad, 0xe4, 0x00, 0x81,
];

fn test_service(name: &str) -> (PbftService, Arc<Storage>) {
    let path = crate::test_paths::new_path(&format!("rustaxa_consensus_pbft_leader_{name}"));
    let storage = Arc::new(Storage::new(Config::new(path)).unwrap());
    let service = PbftService::restore(
        storage.clone(),
        PbftServiceConfig {
            genesis_lambda_ms: 100,
            cacti_lambda_max_ms: 100,
            cacti_lambda_default_ms: 100,
            cacti_block: u64::MAX,
            max_exponential_lambda_ms: 60_000,
            max_steps: 13,
            deadline_ms: 400,
            block_propagation_ms: None,
            polling_interval_ms: 100,
            report_malicious_behaviour: true,
            magnolia_activation_period: 0,
            ficus_activation_period: 0,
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
            process_synced_policy: crate::pbft::service::PbftProcessSyncedPolicy {
                chain_id: 2999,
                lambda_min_ms: 100,
                lambda_change_interval: 10,
                lambda_change_ms: 10,
                consensus_delay_ms: 400,
                dpos_blocks_per_year: 500,
                recently_finalized_factor: 3,
            },
        },
    )
    .unwrap();
    (service, storage)
}

fn voter_from_secret(secret: &[u8; 32]) -> H160 {
    let key = SigningKey::from_slice(secret).unwrap();
    let public_key = key.verifying_key().to_sec1_point(false);
    H160::from_slice(&keccak256(&public_key.as_bytes()[1..])[12..])
}

fn insert_proposal_vote(
    service: &PbftService,
    block_hash: [u8; 32],
    node_secret: [u8; 32],
    weight: u64,
) -> H256 {
    let generated = generate_pbft_vote(PbftVoteGenerationInput {
        block_hash: block_hash.into(),
        vote_type: PbftVoteType::Propose,
        period: 12,
        round: 2,
        step: 1,
        node_secret,
        vrf_secret: VRF_SECRET,
        expected_voter: voter_from_secret(&node_secret),
        expected_vrf_public_key: vrf::public_key_from_secret(&VRF_SECRET).unwrap(),
    })
    .unwrap();
    let vote = VerifiedVote::new(
        generated.vote_hash,
        generated.block_hash,
        generated.voter,
        generated.period,
        generated.round,
        generated.step,
        generated.vote_type,
        weight,
    )
    .unwrap();
    let weighted = build_weighted_pbft_vote_payload(&generated.vote_rlp, weight).unwrap();
    let mut runtime = service.verified_votes().lock().unwrap();
    runtime
        .verified_votes_mut()
        .add_verified_vote(vote.clone(), None)
        .unwrap();
    runtime.retain_weighted_payload(&vote, weighted).unwrap();
    generated.vote_hash
}

fn insert_proposed_block(
    service: &PbftService,
    block_hash: [u8; 32],
    pivot_hash: [u8; 32],
    block_rlp: Vec<u8>,
) {
    insert_proposed_block_with_period(service, 12, block_hash, pivot_hash, block_rlp);
}

fn insert_proposed_block_with_period(
    service: &PbftService,
    period: u64,
    block_hash: [u8; 32],
    pivot_hash: [u8; 32],
    block_rlp: Vec<u8>,
) {
    assert!(service.proposed_blocks().write().unwrap().push(
        period,
        H256::from(block_hash),
        H256::from(pivot_hash),
        block_rlp,
    ));
}

fn insert_proposal_vote_with_period(
    service: &PbftService,
    block_hash: [u8; 32],
    node_secret: [u8; 32],
    weight: u64,
    period: u64,
) -> H256 {
    let generated = generate_pbft_vote(PbftVoteGenerationInput {
        block_hash: block_hash.into(),
        vote_type: PbftVoteType::Propose,
        period,
        round: 2,
        step: 1,
        node_secret,
        vrf_secret: VRF_SECRET,
        expected_voter: voter_from_secret(&node_secret),
        expected_vrf_public_key: vrf::public_key_from_secret(&VRF_SECRET).unwrap(),
    })
    .unwrap();
    let vote = VerifiedVote::new(
        generated.vote_hash,
        generated.block_hash,
        generated.voter,
        generated.period,
        generated.round,
        generated.step,
        generated.vote_type,
        weight,
    )
    .unwrap();
    let weighted = build_weighted_pbft_vote_payload(&generated.vote_rlp, weight).unwrap();
    let mut runtime = service.verified_votes().lock().unwrap();
    runtime
        .verified_votes_mut()
        .add_verified_vote(vote.clone(), None)
        .unwrap();
    runtime.retain_weighted_payload(&vote, weighted).unwrap();
    generated.vote_hash
}

fn test_dag_transaction_service_config() -> DagTransactionServiceConfig {
    DagTransactionServiceConfig {
        transaction: TransactionServiceConfig {
            queue_max_size: 16,
            gas_pricer_config: GasPricerConfig {
                percentile: 50,
                minimum_price: U256::one(),
                history_blocks: 0,
                is_light_node: false,
                blocks_gas_pricer: false,
            },
            proposal_dag_gas_limit: 1_000_000,
        },
        dag: DagServiceConfig {
            genesis_hash: H256::repeat_byte(1),
            dag_expiry_limit: 32,
            max_levels_per_period: 100,
        },
        sortition: SortitionConfig {
            params: SortitionParams {
                vrf: VrfParams {
                    threshold_upper: 0x100,
                },
                vdf: VdfParams {
                    difficulty_min: 1,
                    difficulty_max: 10,
                    difficulty_stale: 5,
                    lambda_bound: 100,
                },
            },
            changes_count_for_average: 8,
            dag_efficiency_targets: (5_000, 10_000),
            changing_interval: 10,
            computation_interval: 5,
        },
    }
}

fn test_dag_transaction_service(storage: &Arc<Storage>) -> DagTransactionService {
    DagTransactionService::restore(storage.clone(), test_dag_transaction_service_config()).unwrap()
}

fn test_final_chain(storage: &Arc<Storage>) -> FinalChain {
    let stake = U256::from(5_000u64).to_big_endian().to_vec();
    FinalChain::new(
        storage.clone(),
        0.into(),
        0,
        Vec::new(),
        vec![GenesisValidator {
            address: [1u8; 20],
            vrf_key: [1u8; 32],
            total_stake: stake.clone(),
            delegations: vec![([1u8; 20], stake)],
            metadata: GenesisValidatorMetadata {
                owner: [1u8; 20],
                commission: 0,
                description: String::new(),
                endpoint: String::new(),
            },
        }],
        GenesisDposConfig {
            eligibility_balance_threshold: DposTokenAmount::from(U256::from(1_000u64)),
            vote_eligibility_balance_step: DposTokenAmount::from(U256::from(1_000u64)),
            validator_maximum_stake: DposTokenAmount::from(U256::from(30_000u64)),
            minimum_deposit: DposTokenAmount::zero(),
            commission_change_delta: 0,
            commission_change_frequency: 0,
            delegation_delay: 2,
            dag_vdf_sortition_total_vote_count_until_period: 0.into(),
        },
    )
    .unwrap()
}

fn test_dag_order_hash(payload: &crate::dag_service::DagRuntimeNonFinalizedSyncPayload) -> H256 {
    let mut stream = RlpStream::new_list(1);
    stream.begin_list(payload.storage.blocks.len());
    for block in &payload.storage.blocks {
        let bytes: &[u8] = block.hash.as_bytes();
        stream.append(&bytes);
    }
    let mut out = [0_u8; 32];
    let mut hasher = Keccak::v256();
    hasher.update(&stream.out());
    hasher.finalize(&mut out);
    H256(out)
}

fn dag_block_with_payload(
    pivot_hash: H256,
    level: u64,
    transactions: &[H256],
    gas_estimation: u64,
) -> Vec<u8> {
    let mut vdf = RlpStream::new_list(4);
    vdf.append(&vec![0x11_u8; 80]);
    vdf.append(&vec![0x22_u8]);
    vdf.append(&vec![0x33_u8]);
    vdf.append(&1_u16);

    let mut block = RlpStream::new_list(8);
    block.append(&pivot_hash);
    block.append(&level);
    block.append(&0_u64);
    block.append(&vdf.out().to_vec());
    block.begin_list(0);
    block.begin_list(transactions.len());
    for hash in transactions {
        block.append(hash);
    }
    block.append(&&[0_u8; 65][..]);
    block.append(&gas_estimation);
    block.out().to_vec()
}

fn composed_signed_pbft_block(period: u64) -> (Vec<u8>, PbftBlockLink) {
    let append_unsigned = |stream: &mut RlpStream| {
        stream.append(&H256::from_low_u64_be(period));
        stream.append(&H256::from_low_u64_be(period + 1));
        stream.append(&H256::from_low_u64_be(period + 2));
        stream.append(&H256::from_low_u64_be(period + 2));
        stream.append(&period);
        stream.append(&1_u64);
        stream.begin_list(0);
    };
    let mut unsigned = RlpStream::new_list(7);
    append_unsigned(&mut unsigned);
    let mut digest = [0_u8; 32];
    let mut hasher = Keccak::v256();
    hasher.update(&unsigned.out());
    hasher.finalize(&mut digest);
    let signing_key = SigningKey::from_slice(&[0x63; 32]).unwrap();
    let (signature, recovery_id) = signing_key.sign_prehash(&digest).unwrap();
    let mut signature = signature.to_bytes().to_vec();
    signature.push(recovery_id.to_byte());

    let mut stream = RlpStream::new_list(8);
    append_unsigned(&mut stream);
    stream.append(&signature);
    let block_rlp = stream.out().to_vec();
    let link =
        PbftBlockLink::try_from(SignedPbftBlockRlp::new(&block_rlp)).expect("block link parse");
    (block_rlp, link)
}

fn composed_signed_pbft_block_with_parts(
    period: u64,
    pivot_hash: H256,
    order_hash: H256,
    final_chain_hash: H256,
) -> (Vec<u8>, PbftBlockLink) {
    let append_unsigned = |stream: &mut RlpStream| {
        stream.append(&H256::zero());
        stream.append(&pivot_hash);
        stream.append(&order_hash);
        stream.append(&final_chain_hash);
        stream.append(&period);
        stream.append(&0_u64);
        stream.begin_list(0);
    };
    let mut unsigned = RlpStream::new_list(7);
    append_unsigned(&mut unsigned);
    let mut digest = [0_u8; 32];
    let mut hasher = Keccak::v256();
    hasher.update(&unsigned.out());
    hasher.finalize(&mut digest);
    let signing_key = SigningKey::from_slice(&[0x63; 32]).unwrap();
    let (signature, recovery_id) = signing_key.sign_prehash(&digest).unwrap();
    let mut signature = signature.to_bytes().to_vec();
    signature.push(recovery_id.to_byte());

    let mut stream = RlpStream::new_list(8);
    append_unsigned(&mut stream);
    stream.append(&signature);
    let block_rlp = stream.out().to_vec();
    let link =
        PbftBlockLink::try_from(SignedPbftBlockRlp::new(&block_rlp)).expect("block link parse");
    (block_rlp, link)
}

fn validation(
    candidate: &PbftLeaderCandidateSnapshot,
    status: PbftLeaderCandidateValidationStatus,
) -> PbftLeaderCandidateValidation {
    PbftLeaderCandidateValidation {
        vote_hash: candidate.vote_hash,
        block_hash: candidate.block_hash,
        status,
    }
}

fn finish_request(
    snapshot: &PbftLeaderSelectionSnapshot,
    validations: Vec<PbftLeaderCandidateValidation>,
) -> PbftLeaderSelectionFinishRequest {
    PbftLeaderSelectionFinishRequest {
        period: snapshot.period,
        round: snapshot.round,
        snapshot_fingerprint: snapshot.snapshot_fingerprint,
        validations,
    }
}

mod composed;
mod snapshot;
