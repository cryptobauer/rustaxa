//! Shared fixtures for DAG and transaction service tests.

pub(crate) mod packing_fixture;
mod restore;
use k256::ecdsa::signature::hazmat::PrehashSigner;
use packing_fixture::{insert_pack_transaction, insert_verify_transaction, install_pack_session};
mod candidate_fixture;
use candidate_fixture::InputFixture;
mod add_block;
mod add_block_facts;
mod candidate;
mod candidate_capture;
mod finalization;
mod proposer_pack;
mod proposer_recovery;
mod verification;
mod verification_execution;

use super::*;

use crate::dag::{
    DAG_PROPOSER_ACTION_CONTINUE, DAG_PROPOSER_REASON_TRANSACTION_POOL_EMPTY,
    DAG_VERIFY_REJECT_FAILED_VDF_VERIFICATION, DAG_VERIFY_REJECT_FUTURE_BLOCK,
    DAG_VERIFY_REJECT_MISSING_TRANSACTION, DagFrontier, DagManagerBlock, DagProposerAttemptPlan,
    DagProposerFrontierFacts, ensure_proposal_period_mapping, save_dag_block_to_storage,
};

use crate::dag::service::{
    DagProposerObservation, DagProposerRetryState, DagProposerSession, DagProposerSessionAction,
    DagProposerSessionBeginInput, DagProposerTransactionObservation, DagVerifyBlockSession,
    DagVerifyBlockSessionAction,
};

use crate::gas_pricer::GasPricerConfig;

use crate::sortition::{
    HUNDRED_PERCENT, SortitionParams, SortitionParamsChange, VdfParams, VrfParams,
};

use crate::transaction::queue::TransactionQueueEntry;

use crate::transaction::service::{
    TM_TRANSACTION_VIEW_SOURCE_NON_FINALIZED_SIDECAR, TM_TRANSACTION_VIEW_SOURCE_QUEUE,
};

use anyhow::{Result, anyhow};

use ethereum_types::{H256, U256};

use k256::ecdsa::SigningKey;

use rlp::RlpStream;

use rustaxa_storage::Config;

use rustaxa_types::{
    DposTokenAmount, GenesisDposConfig, GenesisValidator, GenesisValidatorMetadata,
};

use rustaxa_vdf::prover::CancellationToken;

use rustaxa_vdf::sortition::{self, LegacySortitionParams};

use rustaxa_vdf::vrf::public_key_from_secret;

use std::path::PathBuf;

use std::sync::Barrier;

use tiny_keccak::{Hasher, Keccak};

fn unique_temp_dir(name: &str) -> PathBuf {
    crate::test_paths::new_path(name)
}

pub(crate) fn service_config() -> DagTransactionServiceConfig {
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
            dag_efficiency_targets: (HUNDRED_PERCENT / 2, HUNDRED_PERCENT),
            changing_interval: 10,
            computation_interval: 5,
        },
    }
}

fn sortition_snapshot(root: &DagTransactionService) -> Result<(u16, u64)> {
    let sortition = root.lock_sortition()?;
    Ok((
        sortition.current_params().vrf.threshold_upper,
        sortition.params_changes().len() as u64,
    ))
}

fn keccak256(bytes: &[u8]) -> H256 {
    let mut output = [0_u8; 32];
    let mut hasher = Keccak::v256();
    hasher.update(bytes);
    hasher.finalize(&mut output);
    H256(output)
}

fn signed_legacy_transaction_rlp(signing_key: &SigningKey) -> Vec<u8> {
    let chain_id = 2999_u64;
    let mut unsigned = RlpStream::new_list(9);
    unsigned.append(&U256::from(1));
    unsigned.append(&U256::from(2));
    unsigned.append(&21_000_u64);
    unsigned.append(&H160::repeat_byte(0x44));
    unsigned.append(&U256::from(3));
    unsigned.append(&Vec::<u8>::new());
    unsigned.append(&U256::from(chain_id));
    unsigned.append(&U256::zero());
    unsigned.append(&U256::zero());
    let (signature, recovery_id) = signing_key
        .sign_prehash(keccak256(&unsigned.out()).as_bytes())
        .expect("test transaction signing must succeed");
    let signature = signature.to_bytes();
    let mut signed = RlpStream::new_list(9);
    signed.append(&U256::from(1));
    signed.append(&U256::from(2));
    signed.append(&21_000_u64);
    signed.append(&H160::repeat_byte(0x44));
    signed.append(&U256::from(3));
    signed.append(&Vec::<u8>::new());
    signed.append(&U256::from(
        chain_id * 2 + 35 + u64::from(recovery_id.to_byte()),
    ));
    signed.append(&U256::from_big_endian(&signature[..32]));
    signed.append(&U256::from_big_endian(&signature[32..]));
    signed.out().to_vec()
}

pub(crate) const PROPOSER_VRF_SECRET: [u8; 64] = [
    0x90, 0xf5, 0x9a, 0x7e, 0xe7, 0xa3, 0x92, 0xc8, 0x11, 0xc5, 0xd2, 0x99, 0xb5, 0x57, 0xa4, 0xe0,
    0x9e, 0x61, 0x0d, 0xe7, 0xd1, 0x09, 0xd6, 0xb3, 0xfc, 0xb1, 0x9a, 0xb8, 0xd5, 0x1c, 0x9a, 0x0d,
    0x93, 0x1f, 0x5e, 0x7d, 0xb0, 0x7c, 0x99, 0x69, 0xe4, 0x38, 0xdb, 0x7e, 0x28, 0x7e, 0xab, 0xba,
    0xac, 0xa4, 0x9c, 0xa4, 0x14, 0xf5, 0xf3, 0xa4, 0x02, 0xea, 0x69, 0x97, 0xad, 0xe4, 0x00, 0x81,
];

fn signing_address(key: &SigningKey) -> [u8; 20] {
    let public_key = key.verifying_key().to_sec1_point(false);
    let hash = keccak256(&public_key.as_bytes()[1..]);
    hash.as_bytes()[12..].try_into().expect("address bytes")
}

fn proposer_address() -> [u8; 20] {
    signing_address(&SigningKey::from_slice(&[0x44; 32]).expect("proposer signing key"))
}

pub(crate) fn proposer_begin_input() -> DagProposerSessionBeginInput {
    DagProposerSessionBeginInput {
        max_non_finalized_transactions: 100,
        dag_expiry_level_limit: 100,
        wallet_vrf_public_key: public_key_from_secret(&PROPOSER_VRF_SECRET)
            .expect("proposer VRF public key"),
        proposer_address: proposer_address(),
        max_non_finalized_dag_blocks: 100,
        max_non_finalized_dag_blocks_low_difficulty: 50,
        max_retry_count: 20,
        proposal_weight_limit: 100_000,
        total_transaction_shards: 1,
        node_transaction_shard: 0,
        shard_period_interval: 10,
        pbft_gas_limit: 1_000_000,
        dag_gas_limit: 100_000,
        max_tips: 16,
    }
}

fn report_proposer_facts_and_vrf(
    root: &DagTransactionService,
    session_id: u64,
    final_chain: &FinalChain,
) -> Result<DagProposerSessionStep> {
    let step = root.report_proposer_final_chain_facts_with_final_chain(session_id, final_chain)?;
    if !matches!(step.action, DagProposerSessionAction::ProveVrf) {
        return Ok(step);
    }
    let proof = rustaxa_vdf::vrf::prove(&PROPOSER_VRF_SECRET, &step.vrf_input)?;
    let public_key = rustaxa_vdf::vrf::public_key_from_secret(&PROPOSER_VRF_SECRET)?;
    let output = rustaxa_vdf::vrf::verify_output(&public_key, &proof, &step.vrf_input)?
        .context("test proposer VRF output")?;
    root.report_proposer_vrf(
        session_id,
        DagProposerVrfReport {
            proof: proof.to_vec(),
            output: output.to_vec(),
        },
    )
}

pub(crate) fn final_chain_with_proposer(storage: Arc<Storage>, address: [u8; 20]) -> FinalChain {
    let stake = U256::from(10_000u64).to_big_endian().to_vec();
    FinalChain::new(
        storage,
        0.into(),
        0,
        Vec::new(),
        vec![GenesisValidator {
            address,
            vrf_key: public_key_from_secret(&PROPOSER_VRF_SECRET).expect("proposer VRF public key"),
            total_stake: stake.clone(),
            delegations: vec![(address, stake)],
            metadata: GenesisValidatorMetadata {
                owner: address,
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
            delegation_delay: 0,
            dag_vdf_sortition_total_vote_count_until_period: 0.into(),
        },
    )
    .expect("native FinalChain")
}

fn signed_dag_block(seed: u8) -> Vec<u8> {
    let unsigned = composed_add_block_rlp(H256::repeat_byte(1), 1, &[]);
    let mut block = rustaxa_types::dag::DagBlock::try_from(
        rustaxa_types::codec::rlp::dag::DagBlockRlp::new(&unsigned),
    )
    .expect("test DAG block should decode");
    let key = SigningKey::from_slice(&[seed; 32]).expect("test DAG signing key");
    let (signature, recovery_id) = key
        .sign_prehash(block.signing_hash().as_bytes())
        .expect("test DAG block should sign");
    block.signature[..64].copy_from_slice(&signature.to_bytes());
    block.signature[64] = recovery_id.to_byte();

    let mut encoded = RlpStream::new_list(8);
    encoded.append(&block.pivot);
    encoded.append(&block.level);
    encoded.append(&block.timestamp);
    encoded.append(&block.vdf);
    encoded.append_list(&block.tips);
    encoded.append_list(&block.transactions);
    encoded.append(&block.signature.as_ref());
    encoded.append(&block.gas_estimation);
    encoded.out().to_vec()
}

fn vdf_test_block(vdf_payload: Vec<u8>) -> Vec<u8> {
    let mut block = RlpStream::new_list(8);
    block.append(&H256::repeat_byte(1));
    block.append(&1_u64);
    block.append(&0_u64);
    block.append(&vdf_payload);
    block.begin_list(0);
    block.begin_list(0);
    block.append(&&[0_u8; 65][..]);
    block.append(&0_u64);
    block.out().to_vec()
}

fn signed_vdf_test_block(vdf_payload: Vec<u8>) -> Vec<u8> {
    let mut block = rustaxa_types::dag::DagBlock::try_from(
        rustaxa_types::codec::rlp::dag::DagBlockRlp::new(&vdf_test_block(vdf_payload)),
    )
    .expect("test VDF DAG block should decode");
    let key = SigningKey::from_slice(&[0x44; 32]).expect("test DAG signing key");
    let (signature, recovery_id) = key
        .sign_prehash(block.signing_hash().as_bytes())
        .expect("test VDF DAG block should sign");
    block.signature[..64].copy_from_slice(&signature.to_bytes());
    block.signature[64] = recovery_id.to_byte();

    let mut encoded = RlpStream::new_list(8);
    encoded.append(&block.pivot);
    encoded.append(&block.level);
    encoded.append(&block.timestamp);
    encoded.append(&block.vdf);
    encoded.append_list(&block.tips);
    encoded.append_list(&block.transactions);
    encoded.append(&block.signature.as_ref());
    encoded.append(&block.gas_estimation);
    encoded.out().to_vec()
}

fn valid_vdf_request(threshold_upper: u16, proposal_period_hash: H256) -> DagVerifyBlockVdfRequest {
    let placeholder = vdf_test_block(Vec::new());
    let vrf_input = crate::dag::construct_dag_vrf_input(1, proposal_period_hash);
    let vdf_input = crate::dag::construct_dag_vdf_message_from_block_rlp(&placeholder)
        .expect("VDF message should build");
    let proof = sortition::prove_legacy_vdf_sortition(
        LegacySortitionParams {
            vrf_threshold_upper: threshold_upper,
            vdf_difficulty_min: 1,
            vdf_difficulty_max: 10,
            vdf_difficulty_stale: 5,
            vdf_lambda_bound: 100,
        },
        &PROPOSER_VRF_SECRET,
        &vrf_input,
        &vdf_input,
        1,
        1,
        &CancellationToken::new(),
    )
    .expect("VDF proof should generate");
    let mut payload = RlpStream::new_list(4);
    payload.append(&&proof.vrf_proof[..]);
    payload.append(&proof.vdf_proof);
    payload.append(&proof.vdf_output);
    payload.append(&proof.difficulty);
    DagVerifyBlockVdfRequest {
        cursor_id: 0,
        block_rlp: signed_vdf_test_block(payload.out().to_vec()),
        block_level: 1,
        proposal_period_hash,
    }
}

fn begin_verify_authorization(
    root: &DagTransactionService,
    block_rlp: Vec<u8>,
) -> Result<DagVerifyBlockSessionStep> {
    root.begin_verify_block_session(DagVerifyBlockSessionInput {
        block_hash: keccak256(&block_rlp).to_fixed_bytes(),
        block_level: 1,
        pivot: [1; 32],
        tips: Vec::new(),
        block_transaction_hashes: Vec::new(),
        supplied_transaction_hashes: Vec::new(),
        block_rlp,
    })?;
    let preparation = root.prepare_verify_block_transactions()?;
    root.complete_verify_block_transactions(DagVerifyBlockTransactionCompletionReport {
        cursor_id: preparation.cursor_id,
        proposal_period: preparation.proposal_period,
        account_nonce_facts: Vec::new(),
    })
}

fn begin_verify_vdf(
    root: &DagTransactionService,
    final_chain: &FinalChain,
    block_rlp: Vec<u8>,
) -> Result<DagVerifyBlockSessionStep> {
    let authorization = begin_verify_authorization(root, block_rlp)?;
    assert_eq!(authorization.action, 2);
    root.report_verify_block_authorization_with_final_chain(final_chain)
}

fn composed_add_block_rlp(pivot: H256, level: u64, transactions: &[H256]) -> Vec<u8> {
    composed_add_block_rlp_with_gas(pivot, level, transactions, 0)
}

fn composed_add_block_rlp_with_gas(
    pivot: H256,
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
    block.append(&pivot);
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

fn add_block_request(block_rlp: Vec<u8>, save: bool) -> DagAddBlockPrepareRequest {
    DagAddBlockPrepareRequest {
        expected_hash: keccak256(&block_rlp),
        block_rlp,
        validate_hash: true,
        save,
        proposed: false,
        transactions: Vec::new(),
    }
}

fn period_data_with_transaction_rlps(transactions: &[Vec<u8>]) -> Vec<u8> {
    let mut txs = RlpStream::new_list(transactions.len());
    for tx in transactions {
        txs.append_raw(tx, 1);
    }
    let mut period_data = RlpStream::new_list(5);
    period_data.append_raw(&[0xC0], 1);
    period_data.append_raw(&[0xC0], 1);
    period_data.append_raw(&[0xC0], 1);
    period_data.append_raw(&txs.out(), 1);
    period_data.append_raw(&[0xC0], 1);
    period_data.out().to_vec()
}

#[test]
fn transaction_gossip_snapshot_stops_in_nonce_order_at_both_limits() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let storage = Arc::new(Storage::new(Config::new(dir.path().to_owned()))?);
    let mut config = service_config();
    config.transaction.queue_max_size = 100_000;
    let root = DagTransactionService::restore(storage, config)?;
    {
        let mut state = root.lock_transaction()?;
        for id in (0_u64..5_501).rev() {
            state.queue.insert(
                TransactionQueueEntry {
                    hash: H256::from_low_u64_be(id + 1),
                    sender: [(id / 100 + 1) as u8; 20].into(),
                    nonce: (id % 100).into(),
                    gas_price: (id + 1).into(),
                    gas: 21_000,
                    data_size: 8,
                    rlp: id.to_be_bytes().to_vec(),
                    last_block_number: 0,
                },
                true,
            )?;
        }
    }
    for (limit, count) in [(0, 0), (101, 101), (u64::MAX, 5_500)] {
        let groups = root.transaction_gossip_snapshot(limit)?;
        assert_eq!(groups.len(), usize::div_ceil(count, 100));
        let mut id = 0_u64;
        for group in groups {
            assert_eq!(group.sender.as_bytes(), &[(id / 100 + 1) as u8; 20]);
            assert!(!group.transactions.is_empty());
            for entry in group.transactions {
                assert_eq!(entry.hash, H256::from_low_u64_be(id + 1));
                assert_eq!(entry.transaction_rlp, id.to_be_bytes());
                id += 1;
            }
        }
        assert_eq!(id as usize, count);
    }
    let periodic = root.periodic_gossip(false, &[])?;
    assert_eq!(periodic.len(), 56);
    assert_eq!(
        periodic
            .iter()
            .map(|group| group.transactions.len())
            .sum::<usize>(),
        5500
    );
    for (index, group) in periodic.iter().enumerate() {
        assert_eq!(group.sender.as_bytes(), &[(index + 1) as u8; 20]);
        for (nonce, entry) in group.transactions.iter().enumerate() {
            let id = (index * 100 + nonce) as u64;
            assert_eq!(entry.hash, H256::from_low_u64_be(id + 1));
            assert_eq!(entry.transaction_rlp, id.to_be_bytes());
        }
    }
    let mut state = root.lock_transaction()?;
    let queue = &mut state.queue;
    assert!(queue.gossip_groups(0, false, &[]).is_empty());
    for index in 0..57 {
        for lane in [false, true] {
            let groups = queue.gossip_groups(1, lane, &[]);
            assert_eq!(groups.len(), 1);
            assert_eq!(
                groups[0][0].sender.as_bytes(),
                &[(index % 56 + 1) as u8; 20]
            );
        }
    }
    for lane in [false, true] {
        let groups = queue.gossip_groups(112, lane, &[]);
        assert_eq!(groups.len(), 56);
        assert_eq!(groups.iter().map(Vec::len).sum::<usize>(), 112);
        assert_eq!(groups[0].len(), 3);
        assert_eq!(groups.iter().filter(|g| g.len() == 1).count(), 1);
        assert_eq!(groups.iter().filter(|g| g.len() == 2).count(), 54);
    }
    assert_eq!(queue.size(), 5_501);
    Ok(())
}
