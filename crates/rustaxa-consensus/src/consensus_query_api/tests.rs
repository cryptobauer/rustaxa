use super::*;
use ethereum_types::U256;
use k256::ecdsa::SigningKey;
use rlp::RlpStream;
use rustaxa_storage::Config;
use rustaxa_types::codec::rlp::final_chain::StoredBlockHeaderRlpOwned;
use rustaxa_types::pillar::{
    PillarBlock, PillarVote, ValidatorVoteCountChange, encode_optimized_pillar_votes_bundle_rlp,
};
use std::sync::Arc;

fn test_storage(name: &str) -> (std::path::PathBuf, Arc<Storage>) {
    let path = crate::test_paths::new_path(name);
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    (path, storage)
}

fn period_data_rlp(pbft_block_rlp: &[u8]) -> Vec<u8> {
    let mut stream = RlpStream::new_list(5);
    stream.append_raw(pbft_block_rlp, 1);
    stream.append_raw(&[0xC0], 1);
    stream.append_raw(&[0xC0], 1);
    stream.append_raw(&[0xC0], 1);
    stream.append_raw(&[0xC0], 1);
    stream.out().to_vec()
}

fn period_data_rlp_with_dag_bundle(pbft_block_rlp: &[u8]) -> Vec<u8> {
    let mut dag_bundle = RlpStream::new_list(3);
    dag_bundle.begin_list(0);
    dag_bundle.begin_list(0);
    dag_bundle.begin_list(0);

    let mut stream = RlpStream::new_list(5);
    stream.append_raw(pbft_block_rlp, 1);
    stream.append_raw(&[0xC0], 1);
    stream.append_raw(&dag_bundle.out(), 1);
    stream.append_raw(&[0xC0], 1);
    stream.append_raw(&[0xC0], 1);
    stream.out().to_vec()
}

fn canonical_pbft_vote_rlp(
    period: u64,
    round: u64,
    step: u64,
    block_hash: H256,
    proof: &[u8],
    signature: &[u8],
) -> Vec<u8> {
    let mut sortition = RlpStream::new_list(4);
    sortition.append(&period);
    sortition.append(&round);
    sortition.append(&step);
    sortition.append(&proof);
    let sortition_rlp = sortition.out().to_vec();

    let mut vote = RlpStream::new_list(3);
    vote.append(&block_hash);
    vote.append(&sortition_rlp);
    vote.append(&signature);
    vote.out().to_vec()
}

fn optimized_vote_rlp(proof: &[u8], signature: &[u8]) -> Vec<u8> {
    let mut vote = RlpStream::new_list(2);
    vote.append(&proof);
    vote.append(&signature);
    vote.out().to_vec()
}

fn period_data_with_cert_votes_rlp(
    block_hash: H256,
    certified_period: u64,
    round: u64,
    step: u64,
    optimized_vote_rlps: &[Vec<u8>],
) -> Vec<u8> {
    let mut votes = RlpStream::new_list(optimized_vote_rlps.len());
    for vote_rlp in optimized_vote_rlps {
        votes.append_raw(vote_rlp, 1);
    }

    let mut votes_bundle = RlpStream::new_list(5);
    votes_bundle.append(&block_hash);
    votes_bundle.append(&certified_period);
    votes_bundle.append(&round);
    votes_bundle.append(&step);
    votes_bundle.append_raw(&votes.out(), 1);

    let mut stream = RlpStream::new_list(5);
    stream.append_raw(&[0xC0], 1);
    stream.append_raw(&votes_bundle.out(), 1);
    stream.append_raw(&[0xC0], 1);
    stream.append_raw(&[0xC0], 1);
    stream.append_raw(&[0xC0], 1);
    stream.out().to_vec()
}

fn period_data_with_pillar_votes_rlp(votes_bundle_rlp: &[u8]) -> Vec<u8> {
    let mut stream = RlpStream::new_list(5);
    stream.append_raw(&[0xC0], 1);
    stream.append_raw(&[0xC0], 1);
    stream.append_raw(&[0xC0], 1);
    stream.append_raw(&[0xC0], 1);
    stream.append_raw(votes_bundle_rlp, 1);
    stream.out().to_vec()
}

fn period_data_with_transactions_rlp(transaction_rlps: &[Vec<u8>]) -> Vec<u8> {
    let mut transactions = RlpStream::new_list(transaction_rlps.len());
    for transaction_rlp in transaction_rlps {
        transactions.append_raw(transaction_rlp, 1);
    }

    let mut stream = RlpStream::new_list(5);
    stream.append_raw(&[0xC0], 1);
    stream.append_raw(&[0xC0], 1);
    stream.append_raw(&[0xC0], 1);
    stream.append_raw(&transactions.out(), 1);
    stream.append_raw(&[0xC0], 1);
    stream.out().to_vec()
}

fn receipt_list_rlp(receipt_rlps: &[Vec<u8>]) -> Vec<u8> {
    let mut receipts = RlpStream::new_list(receipt_rlps.len());
    for receipt_rlp in receipt_rlps {
        receipts.append_raw(receipt_rlp, 1);
    }
    receipts.out().to_vec()
}

fn hash_list_rlp(hashes: &[H256]) -> Vec<u8> {
    let mut stream = RlpStream::new_list(hashes.len());
    for hash in hashes {
        stream.append(&hash.as_bytes());
    }
    stream.out().to_vec()
}

fn signature(value: u8) -> [u8; 65] {
    let mut signature = [value; 65];
    signature[64] = value & 1;
    signature
}

fn signed_pbft_block_rlp(signing_key: &SigningKey) -> Vec<u8> {
    let mut extra_data = RlpStream::new_list(6);
    extra_data.append(&1u16);
    extra_data.append(&2u16);
    extra_data.append(&3u16);
    extra_data.append(&4u16);
    extra_data.append(&"rustaxa-test".to_string());
    extra_data.append(&H256::from_low_u64_be(55).as_bytes());
    let extra_data_bytes = extra_data.out().to_vec();

    let mut unsigned = RlpStream::new_list(8);
    unsigned.append(&H256::from_low_u64_be(10));
    unsigned.append(&H256::from_low_u64_be(11));
    unsigned.append(&H256::from_low_u64_be(12));
    unsigned.append(&H256::from_low_u64_be(13));
    unsigned.append(&7u64);
    unsigned.append(&99u64);
    unsigned.append_list(&[H256::from_low_u64_be(20), H256::from_low_u64_be(21)]);
    unsigned.append(&extra_data_bytes);
    let message_hash = keccak256(&unsigned.out());
    let (signature, recovery_id) = signing_key
        .sign_prehash_recoverable(message_hash.as_bytes())
        .unwrap();
    let mut signature_bytes = signature.to_bytes().to_vec();
    signature_bytes.push(recovery_id.to_byte());

    let mut signed = RlpStream::new_list(9);
    signed.append(&H256::from_low_u64_be(10));
    signed.append(&H256::from_low_u64_be(11));
    signed.append(&H256::from_low_u64_be(12));
    signed.append(&H256::from_low_u64_be(13));
    signed.append(&7u64);
    signed.append(&99u64);
    signed.append_list(&[H256::from_low_u64_be(20), H256::from_low_u64_be(21)]);
    signed.append(&extra_data_bytes);
    signed.append(&signature_bytes);
    signed.out().to_vec()
}

fn dag_block_rlp() -> Vec<u8> {
    let mut vdf = RlpStream::new_list(4);
    vdf.append(&vec![0x11; 80]);
    vdf.append(&vec![0x22, 0x23]);
    vdf.append(&vec![0x33, 0x34]);
    vdf.append(&7u16);
    let signing_key = SigningKey::from_slice(&[0x43; 32]).unwrap();
    let mut block = DagBlock {
        pivot: H256::from_low_u64_be(1),
        level: 5,
        timestamp: 123,
        vdf: vdf.out().to_vec(),
        tips: vec![H256::from_low_u64_be(2)],
        transactions: vec![H256::from_low_u64_be(3), H256::from_low_u64_be(4)],
        signature: [0; 65],
        gas_estimation: 987,
    };
    let (signature, recovery_id) = signing_key
        .sign_prehash_recoverable(block.signing_hash().as_bytes())
        .unwrap();
    block.signature[..64].copy_from_slice(&signature.to_bytes());
    block.signature[64] = recovery_id.to_byte();

    let mut stream = RlpStream::new_list(8);
    stream.append(&block.pivot);
    stream.append(&block.level);
    stream.append(&block.timestamp);
    stream.append(&block.vdf);
    stream.append_list(&block.tips);
    stream.append_list(&block.transactions);
    stream.append(&block.signature.to_vec());
    stream.append(&block.gas_estimation);
    stream.out().to_vec()
}

fn signed_finalized_dag_bundle_rlp() -> (Vec<u8>, Vec<u8>) {
    let mut vdf = RlpStream::new_list(4);
    vdf.append(&vec![0x11; 80]);
    vdf.append(&vec![0x22, 0x23]);
    vdf.append(&vec![0x33, 0x34]);
    vdf.append(&7u16);
    let transactions = vec![H256::from_low_u64_be(3), H256::from_low_u64_be(4)];
    let signing_key = SigningKey::from_slice(&[0x42; 32]).unwrap();
    let mut block = DagBlock {
        pivot: H256::from_low_u64_be(1),
        level: 5,
        timestamp: 123,
        vdf: vdf.out().to_vec(),
        tips: vec![H256::from_low_u64_be(2)],
        transactions: transactions.clone(),
        signature: [0; 65],
        gas_estimation: 987,
    };
    let (signature, recovery_id) = signing_key
        .sign_prehash_recoverable(block.signing_hash().as_bytes())
        .unwrap();
    block.signature[..64].copy_from_slice(&signature.to_bytes());
    block.signature[64] = recovery_id.to_byte();

    let mut compact_block = RlpStream::new_list(7);
    compact_block.append(&block.pivot);
    compact_block.append(&block.level);
    compact_block.append(&block.timestamp);
    compact_block.append(&block.vdf);
    compact_block.append_list(&block.tips);
    compact_block.append(&block.signature.to_vec());
    compact_block.append(&block.gas_estimation);

    let mut bundle = RlpStream::new_list(3);
    bundle.begin_list(transactions.len());
    for transaction in &transactions {
        bundle.append(transaction);
    }
    bundle.begin_list(1);
    bundle.begin_list(transactions.len());
    for idx in 0..transactions.len() {
        bundle.append(&idx);
    }
    bundle.begin_list(1);
    bundle.append_raw(&compact_block.out(), 1);

    let mut canonical_block = RlpStream::new_list(8);
    canonical_block.append(&block.pivot);
    canonical_block.append(&block.level);
    canonical_block.append(&block.timestamp);
    canonical_block.append(&block.vdf);
    canonical_block.append_list(&block.tips);
    canonical_block.append_list(&block.transactions);
    canonical_block.append(&block.signature.to_vec());
    canonical_block.append(&block.gas_estimation);

    (bundle.out().to_vec(), canonical_block.out().to_vec())
}

fn period_data_with_dag_bundle_rlp(dag_bundle_rlp: &[u8]) -> Vec<u8> {
    let mut stream = RlpStream::new_list(5);
    stream.append_raw(&[0xC0], 1);
    stream.append_raw(&[0xC0], 1);
    stream.append_raw(dag_bundle_rlp, 1);
    stream.append_raw(&[0xC0], 1);
    stream.append_raw(&[0xC0], 1);
    stream.out().to_vec()
}

fn stored_header_rlp() -> Vec<u8> {
    StoredBlockHeaderRlpOwned::from(&StoredFinalChainBlockHeader {
        parent_hash: H256::from_low_u64_be(1),
        state_root: H256::from_low_u64_be(2),
        transactions_root: H256::from_low_u64_be(3),
        receipts_root: H256::from_low_u64_be(4),
        log_bloom: [0xAA; 256].into(),
        gas_used: 55.into(),
        total_reward: rustaxa_types::DposTokenAmount::from(U256::from(66u64)),
    })
    .into_vec()
}

mod blocks;
mod periods;
mod transactions;
