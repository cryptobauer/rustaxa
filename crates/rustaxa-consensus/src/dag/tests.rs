//! DAG graph, proposal, verification, and storage fixtures.

mod benchmark;
mod graph;
mod proposal;
mod proposer_policy;
mod references;
mod state;
mod storage;
mod vdf_sortition;
mod verification;

use super::*;
use k256::ecdsa::signature::hazmat::PrehashSigner;

use k256::ecdsa::SigningKey;

use rlp::RlpStream;

use rustaxa_storage::{Config, StatusField, Storage};

use rustaxa_vdf::prover::{CancellationToken, WesolowskiProver};

use rustaxa_vdf::sortition::{self, LegacySortitionParams};

use rustaxa_vdf::vrf::public_key_from_secret;

fn h(value: u64) -> H256 {
    H256::from_low_u64_be(value)
}

fn set(values: impl IntoIterator<Item = H256>) -> BTreeSet<H256> {
    values.into_iter().collect()
}

fn dag_block_rlp_with_vdf(vdf_rlp: Vec<u8>, transactions: &[H256]) -> Vec<u8> {
    let mut stream = RlpStream::new_list(8);
    stream.append(&h(1));
    stream.append(&7_u64);
    stream.append(&123_u64);
    stream.append(&vdf_rlp);
    stream.begin_list(0);
    stream.begin_list(transactions.len());
    for transaction in transactions {
        stream.append(transaction);
    }
    stream.append(&vec![9_u8; 65]);
    stream.append(&42_u64);
    stream.out().to_vec()
}

fn dag_vdf_test_input(transactions: &[H256]) -> Vec<u8> {
    let mut stream = RlpStream::new();
    stream.append(&h(1));
    for transaction in transactions {
        stream.append(transaction);
    }
    stream.out().to_vec()
}

fn temp_storage(name: &str) -> Storage {
    let dir = crate::test_paths::new_path(name);
    Storage::new(Config::new(dir)).unwrap()
}

fn signed_dag_block_rlp(seed: u8, level: u64, gas_estimation: u64) -> Vec<u8> {
    let signing_key = SigningKey::from_slice(&[seed; 32]).expect("signing key");
    let mut block = DagBlock {
        pivot: h(1),
        level,
        timestamp: 123,
        vdf: vec![1, 2, 3],
        tips: vec![],
        transactions: vec![h(99)],
        signature: [0; 65],
        gas_estimation,
    };
    let (signature, recovery_id) = signing_key
        .sign_prehash(block.signing_hash().as_bytes())
        .expect("sign dag block");
    block.signature[..64].copy_from_slice(&signature.to_bytes());
    block.signature[64] = recovery_id.to_byte();

    let mut stream = RlpStream::new_list(8);
    stream.append(&block.pivot);
    stream.append(&block.level);
    stream.append(&block.timestamp);
    stream.append(&block.vdf);
    stream.append_list(&block.tips);
    stream.append_list(&block.transactions);
    stream.append(&block.signature.as_ref());
    stream.append(&block.gas_estimation);
    stream.out().to_vec()
}

fn vdf_payload_rlp(difficulty: u16, proof: Vec<u8>, output: Vec<u8>) -> Vec<u8> {
    let mut stream = RlpStream::new_list(4);
    stream.append(&vec![0xAB_u8; 80]);
    stream.append(&proof);
    stream.append(&output);
    stream.append(&difficulty);
    stream.out().to_vec()
}

fn sortition_params_for_vdf_tests(difficulty: u16) -> crate::sortition::SortitionParams {
    crate::sortition::SortitionParams {
        vrf: crate::sortition::VrfParams {
            threshold_upper: u16::MAX,
        },
        vdf: crate::sortition::VdfParams {
            difficulty_min: difficulty,
            difficulty_max: difficulty,
            difficulty_stale: difficulty,
            lambda_bound: 128,
        },
    }
}

const SECRET_KEY: [u8; 64] = [
    0x90, 0xf5, 0x9a, 0x7e, 0xe7, 0xa3, 0x92, 0xc8, 0x11, 0xc5, 0xd2, 0x99, 0xb5, 0x57, 0xa4, 0xe0,
    0x9e, 0x61, 0x0d, 0xe7, 0xd1, 0x09, 0xd6, 0xb3, 0xfc, 0xb1, 0x9a, 0xb8, 0xd5, 0x1c, 0x9a, 0x0d,
    0x93, 0x1f, 0x5e, 0x7d, 0xb0, 0x7c, 0x99, 0x69, 0xe4, 0x38, 0xdb, 0x7e, 0x28, 0x7e, 0xab, 0xba,
    0xac, 0xa4, 0x9c, 0xa4, 0x14, 0xf5, 0xf3, 0xa4, 0x02, 0xea, 0x69, 0x97, 0xad, 0xe4, 0x00, 0x81,
];

fn proposer_attempt_input() -> DagProposerAttemptInput {
    let vrf_key = public_key_from_secret(&SECRET_KEY).expect("public key from fixed secret");
    DagProposerAttemptInput {
        transaction_pool_size: 1,
        non_finalized_transaction_count: 0,
        max_non_finalized_transactions: 100,
        frontier: DagProposerFrontierFacts {
            frontier: DagFrontier {
                pivot: h(1),
                tips: vec![],
            },
            propose_level: 2,
            anchor: h(1),
            non_finalized_block_count: 0,
            non_finalized_min_difficulty: u32::MAX,
        },
        proposal_period_found: true,
        proposal_period: 3,
        last_finalized_period: 3,
        dag_expiry_level_limit: 100,
        period_block_hash_found: true,
        period_block_hash: h(9),
        wallet_vrf_public_key: vrf_key,
        test_vrf_secret: SECRET_KEY,
        authorization_facts: DagDposAuthorizationFacts {
            vrf_key: Some(vrf_key),
            vrf_key_found: true,
            sender_eligible_vote_count: 10,
            vdf_sortition_max_vote_count: 20,
            eligibility_status: DAG_VERIFY_DPOS_STATUS_ELIGIBLE,
        },
        sortition_params: crate::sortition::SortitionParams {
            vrf: crate::sortition::VrfParams {
                threshold_upper: u16::MAX,
            },
            vdf: crate::sortition::VdfParams {
                difficulty_min: 3,
                difficulty_max: 3,
                difficulty_stale: 9,
                lambda_bound: 128,
            },
        },
        max_non_finalized_dag_blocks: 100,
        max_non_finalized_dag_blocks_low_difficulty: 50,
        last_propose_level: 0,
        retry_count: 0,
        max_retry_count: 20,
        proposal_weight_limit: 1_000,
        total_transaction_shards: 4,
        node_transaction_shard: 2,
        shard_period_interval: 10,
    }
}
