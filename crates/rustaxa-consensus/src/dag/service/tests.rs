//! DAG service fixtures for restoration and proposer and verifier sessions.

mod proposer;
mod proposer_retry;
mod restore;
mod verification;

use super::*;
use k256::ecdsa::signature::hazmat::PrehashSigner;

use anyhow::Result;

use k256::ecdsa::SigningKey;

use rlp::RlpStream;

use rustaxa_storage::Config;

use rustaxa_types::codec::rlp::pbft::SignedPbftBlockRlp;

use rustaxa_types::pbft::PbftBlockLink;

use rustaxa_vdf::vrf::public_key_from_secret;

fn temp_path(name: &str) -> std::path::PathBuf {
    crate::test_paths::new_path(name)
}

fn signed_pbft_block(period: u64, pivot: H256) -> Vec<u8> {
    let mut block = RlpStream::new_list(8);
    block.append(&H256::from_low_u64_be(10));
    block.append(&pivot);
    block.append(&H256::from_low_u64_be(12));
    block.append(&H256::from_low_u64_be(13));
    block.append(&period);
    block.append(&123u64);
    block.begin_list(0);
    block.append(&vec![0u8; 65]);
    block.out().to_vec()
}

fn period_data(pbft_block: &[u8]) -> Vec<u8> {
    let mut data = RlpStream::new_list(4);
    data.append_raw(pbft_block, 1);
    data.append_empty_data();
    data.append_empty_data();
    data.begin_list(0);
    data.out().to_vec()
}

fn seed_pbft_head(storage: &Storage, period: u64, pivot: H256) -> Result<()> {
    let pbft_block = signed_pbft_block(period, pivot);
    let pbft_link = PbftBlockLink::try_from(SignedPbftBlockRlp::new(&pbft_block))?;
    storage.period().write(period, &period_data(&pbft_block))?;
    storage
        .period()
        .write_pbft_period(pbft_link.block_hash, period)?;
    storage.pbft().write_head(
        H256::zero(),
        format!(
            r#"{{"head_hash":"0x{:064x}","size":{},"non_empty_size":{},"last_pbft_block_hash":"0x{:064x}"}}"#,
            0, period, period, pbft_link.block_hash
        )
        .as_bytes(),
    )?;
    Ok(())
}

fn dag_block(pivot: H256, level: u64, difficulty: u16) -> Vec<u8> {
    let mut vdf = RlpStream::new_list(4);
    vdf.append(&vec![0x11u8; 80]);
    vdf.append(&vec![0x22u8]);
    vdf.append(&vec![0x33u8]);
    vdf.append(&difficulty);

    let mut block = RlpStream::new_list(8);
    block.append(&pivot);
    block.append(&level);
    block.append(&0u64);
    block.append(&vdf.out().to_vec());
    block.begin_list(0);
    block.begin_list(0);
    block.append(&&[0u8; 65][..]);
    block.append(&123u64);
    block.out().to_vec()
}

fn signed_dag_block_rlp(level: u64, tip_gas: u64) -> Vec<u8> {
    let mut vdf = RlpStream::new_list(4);
    vdf.append(&vec![0x11u8; 80]);
    vdf.append(&vec![0x22u8]);
    vdf.append(&vec![0x33u8]);
    vdf.append(&1u16);

    let mut block = RlpStream::new_list(8);
    block.append(&H256::zero());
    block.append(&level);
    block.append(&123u64);
    block.append(&vdf.out().to_vec());
    block.begin_list(0);
    block.begin_list(0);
    block.append(&&[0u8; 65][..]);
    block.append(&tip_gas);
    block.out().to_vec()
}

fn begin_verify_block_session_with_mapping(
    dag: &mut DagServiceGuard<'_>,
    proposal_period: u64,
    block_level: u64,
    tips: Vec<H256>,
    block_transaction_hashes: Vec<H256>,
    supplied_transaction_hashes: Vec<H256>,
) -> Result<()> {
    ensure_proposal_period_mapping(&dag.storage, block_level, proposal_period)?;
    dag.begin_verify_block_session(DagVerifyBlockSessionInput {
        block_hash: [0u8; 32],
        block_level,
        pivot: [1u8; 32],
        tips,
        block_transaction_hashes,
        supplied_transaction_hashes,
        block_rlp: Vec::new(),
    })?;
    Ok(())
}

fn begin_verify_session_for_gas(runtime: &mut DagServiceGuard<'_>, tip: H256) -> Result<()> {
    begin_verify_block_session_with_mapping(runtime, 7, 5, vec![tip], Vec::new(), Vec::new())?;
    let auth = runtime.verify_block_session_apply_transaction_resolution(0);
    assert_eq!(
        auth.action, DAG_VERIFY_SESSION_ACTION_AUTHORIZATION_FACTS,
        "initial verification query must advance to authorization"
    );
    let snapshot = match runtime.prepare_verify_block_authorization() {
        DagVerifyBlockAuthorizationPreparation::Snapshot(snapshot) => snapshot,
        DagVerifyBlockAuthorizationPreparation::Step(_) => {
            anyhow::bail!("verification cursor must await authorization")
        }
    };
    let step = runtime.apply_verify_block_authorization(
        &snapshot,
        DagDposAuthorizationFacts {
            vrf_key: Some([0x44; 32]),
            vrf_key_found: true,
            sender_eligible_vote_count: 11,
            vdf_sortition_max_vote_count: 33,
            eligibility_status: crate::dag::DAG_VERIFY_DPOS_STATUS_ELIGIBLE,
        },
    )?;
    assert_eq!(step.action, DAG_VERIFY_SESSION_ACTION_VDF_SORTITION);
    let vdf_snapshot = runtime.snapshot_verify_block_vdf(step.cursor_id)?;
    let gas_step = runtime
        .complete_verify_block_vdf(&vdf_snapshot, crate::dag::DAG_VERIFY_VDF_STATUS_VALID)?;
    assert_eq!(
        gas_step.action, DAG_VERIFY_SESSION_ACTION_GAS,
        "verification cursor should advance to gas check"
    );
    Ok(())
}

const TEST_VRF_SECRET: [u8; 64] = [
    0x90, 0xf5, 0x9a, 0x7e, 0xe7, 0xa3, 0x92, 0xc8, 0x11, 0xc5, 0xd2, 0x99, 0xb5, 0x57, 0xa4, 0xe0,
    0x9e, 0x61, 0x0d, 0xe7, 0xd1, 0x09, 0xd6, 0xb3, 0xfc, 0xb1, 0x9a, 0xb8, 0xd5, 0x1c, 0x9a, 0x0d,
    0x93, 0x1f, 0x5e, 0x7d, 0xb0, 0x7c, 0x99, 0x69, 0xe4, 0x38, 0xdb, 0x7e, 0x28, 0x7e, 0xab, 0xba,
    0xac, 0xa4, 0x9c, 0xa4, 0x14, 0xf5, 0xf3, 0xa4, 0x02, 0xea, 0x69, 0x97, 0xad, 0xe4, 0x00, 0x81,
];

fn proposer_seed_address(seed: u8) -> [u8; 20] {
    let signing_key = SigningKey::from_slice(&[seed; 32]).expect("proposer seed");
    let encoded = signing_key.verifying_key().to_sec1_point(false);
    let mut hash = [0u8; 32];
    let mut hasher = Keccak::v256();
    hasher.update(&encoded.as_bytes()[1..]);
    hasher.finalize(&mut hash);
    hash[12..]
        .try_into()
        .expect("proposer address slice has fixed length")
}

fn sign_dag_hash(seed: u8, signing_hash: [u8; 32]) -> Vec<u8> {
    let signing_key = SigningKey::from_slice(&[seed; 32]).expect("signing seed");
    let (signature, recovery_id) = signing_key
        .sign_prehash(&signing_hash)
        .expect("sign proposer intent");
    let mut bytes = signature.to_bytes().to_vec();
    bytes.push(recovery_id.to_byte());
    bytes
}

fn proposer_begin_input(vrf_key: [u8; 32]) -> DagProposerSessionBeginInput {
    DagProposerSessionBeginInput {
        max_non_finalized_transactions: 100,
        dag_expiry_level_limit: 100,
        wallet_vrf_public_key: vrf_key,
        proposer_address: proposer_seed_address(0x44),
        max_non_finalized_dag_blocks: 100,
        max_non_finalized_dag_blocks_low_difficulty: 50,
        max_retry_count: 20,
        proposal_weight_limit: 1_000,
        total_transaction_shards: 4,
        node_transaction_shard: 2,
        shard_period_interval: 10,
        pbft_gas_limit: 10_000,
        dag_gas_limit: 1_000,
        max_tips: 16,
    }
}

fn proposer_transaction_observation() -> DagProposerTransactionObservation {
    DagProposerTransactionObservation {
        transaction_pool_size: 1,
        non_finalized_transaction_count: 0,
    }
}

fn proposer_authorization_facts(vrf_key: [u8; 32]) -> DagDposAuthorizationFacts {
    DagDposAuthorizationFacts {
        vrf_key: Some(vrf_key),
        vrf_key_found: true,
        sender_eligible_vote_count: 10,
        vdf_sortition_max_vote_count: 20,
        eligibility_status: crate::dag::DAG_VERIFY_DPOS_STATUS_ELIGIBLE,
    }
}

fn proposer_sortition_params() -> SortitionParams {
    SortitionParams {
        vrf: VrfParams {
            threshold_upper: u16::MAX,
        },
        vdf: VdfParams {
            difficulty_min: 3,
            difficulty_max: 3,
            difficulty_stale: 9,
            lambda_bound: 128,
        },
    }
}

fn proposer_sortition_params_stale() -> SortitionParams {
    SortitionParams {
        vrf: VrfParams {
            threshold_upper: u16::MAX,
        },
        vdf: VdfParams {
            difficulty_min: 9,
            difficulty_max: 9,
            difficulty_stale: 9,
            lambda_bound: 128,
        },
    }
}

fn proposer_vrf_key() -> [u8; 32] {
    public_key_from_secret(&TEST_VRF_SECRET).expect("VRF key from test secret")
}

fn ensure_period_mapping_for_frontier(runtime: &DagServiceState) -> u64 {
    let frontier_level = runtime.state.proposer_frontier_facts().propose_level;
    ensure_proposal_period_mapping(&runtime.storage, frontier_level, 0)
        .expect("frontier mapping should persist");
    frontier_level
}

fn apply_proposer_final_chain_facts(
    runtime: &mut DagServiceGuard<'_>,
    session_id: u64,
    vrf_key: [u8; 32],
    sortition_params: SortitionParams,
) -> Result<DagProposerSessionStep> {
    let snapshot = match runtime.prepare_proposer_final_chain_facts(session_id) {
        DagProposerFinalChainFactsPreparation::Snapshot(snapshot) => snapshot,
        DagProposerFinalChainFactsPreparation::Step(step) => return Ok(*step),
    };
    let step = runtime.apply_proposer_final_chain_facts(
        &snapshot,
        0,
        proposer_authorization_facts(vrf_key),
        sortition_params,
        sortition_params,
    )?;
    if !matches!(step.action, DagProposerSessionAction::ProveVrf) {
        return Ok(step);
    }
    let proof = vrf::prove(&TEST_VRF_SECRET, &step.vrf_input)?;
    let output =
        vrf::verify_output(&vrf_key, &proof, &step.vrf_input)?.context("test VRF output")?;
    runtime.report_proposer_vrf(
        session_id,
        DagProposerVrfReport {
            proof: proof.to_vec(),
            output: output.to_vec(),
        },
    )
}

fn begin_proposer_vdf_session(
    runtime: &mut DagServiceGuard<'_>,
    sortition_params: SortitionParams,
    tx_hash: H256,
) -> Result<u64> {
    let vrf_key = proposer_vrf_key();
    ensure_period_mapping_for_frontier(runtime);
    let session_id = runtime.begin_proposer_session(
        proposer_begin_input(vrf_key),
        proposer_transaction_observation(),
    )?;
    assert_eq!(
        runtime.proposer_session_next(session_id).action,
        DagProposerSessionAction::CollectFinalChainFacts
    );
    let attempt = apply_proposer_final_chain_facts(runtime, session_id, vrf_key, sortition_params)?;
    assert_eq!(
        attempt.action,
        DagProposerSessionAction::PackTransactions,
        "attempt action should request packing, got {:?} reason {:?}",
        attempt.action,
        attempt.reason_code
    );
    runtime.configure_proposer_gas_policy(session_id, 600, 6_000, 600)?;
    assert_eq!(
        runtime.proposer_pack_parameters(session_id)?.weight_limit,
        600
    );
    assert_eq!(
        runtime.proposer_sessions[&session_id]
            .begin_input
            .pbft_gas_limit,
        6_000
    );
    assert_eq!(
        runtime.proposer_sessions[&session_id]
            .begin_input
            .dag_gas_limit,
        600
    );
    assert_eq!(
        runtime
            .apply_proposer_pack(
                session_id,
                false,
                vec![TransactionPackingSelection {
                    hash: tx_hash,
                    gas_used: 100,
                    transaction_rlp: vec![tx_hash.as_bytes()[0]],
                }],
            )?
            .action,
        runtime.proposer_session_next(session_id).action,
        "pack should advance"
    );
    Ok(session_id)
}

fn add_frontier_blocks(runtime: &mut DagServiceGuard<'_>) -> Result<()> {
    runtime.state.add_block(DagManagerBlock {
        hash: H256::from([2u8; 32]),
        pivot: H256::from([1u8; 32]),
        tips: Vec::new(),
        level: 2,
        difficulty: 100,
    })?;
    runtime.state.add_block(DagManagerBlock {
        hash: H256::from([3u8; 32]),
        pivot: H256::from([1u8; 32]),
        tips: vec![H256::from([2u8; 32])],
        level: 3,
        difficulty: 80,
    })?;
    Ok(())
}
