//! Builds signed votes and encoded contract inputs for proof tests.

use super::*;
use k256::ecdsa::SigningKey;
use k256::ecdsa::signature::hazmat::PrehashSigner;
use rlp::RlpStream;

fn hash(byte: u8) -> H256 {
    H256([byte; 32])
}

fn input(hash_a: u8, hash_b: u8) -> DoubleVotingProofInput {
    DoubleVotingProofInput {
        vote_a_hash: hash(hash_a),
        vote_b_hash: hash(hash_b),
        vote_a_period: 10,
        vote_b_period: 10,
        vote_a_round: 2,
        vote_b_round: 2,
        vote_a_step: 3,
        vote_b_step: 3,
        vote_a_rlp: vec![0xc1, 0x01],
        vote_b_rlp: vec![0xc1, 0x02],
        submitters: vec![SlashingSubmitterFact {
            wallet_index: 0,
            nonce: U256::from(7),
            balance: U256::from(1),
        }],
    }
}

fn hex_nibble(value: u8) -> u8 {
    match value {
        b'0'..=b'9' => value - b'0',
        b'a'..=b'f' => value - b'a' + 10,
        b'A'..=b'F' => value - b'A' + 10,
        _ => panic!("invalid hex nibble"),
    }
}

fn hex_bytes(value: &str) -> Vec<u8> {
    let (chunks, remainder) = value.as_bytes().as_chunks::<2>();
    assert!(remainder.is_empty());
    chunks
        .iter()
        .map(|chunk| (hex_nibble(chunk[0]) << 4) | hex_nibble(chunk[1]))
        .collect()
}

fn h256_hex(value: &str) -> H256 {
    H256(hex_bytes(value).try_into().unwrap())
}

fn sign_vote(
    signing_key: &SigningKey,
    block_hash: H256,
    vrf_sortition_rlp: &[u8],
    signature_override: Option<[u8; SIGNATURE_SIZE]>,
    weight: Option<u64>,
) -> (Vec<u8>, [u8; SIGNATURE_SIZE]) {
    let vote_hash = legacy_pbft_vote_hash(block_hash, vrf_sortition_rlp);
    let signature = signature_override.unwrap_or_else(|| {
        let (sig, recovery_id) = signing_key.sign_prehash(vote_hash.as_bytes()).unwrap();
        let signature = sig.to_bytes();
        let mut combined = [0u8; SIGNATURE_SIZE];
        combined[..64].copy_from_slice(&signature);
        combined[64] = recovery_id.to_byte();
        combined
    });

    let mut stream = RlpStream::new_list(if weight.is_some() { 4 } else { 3 });
    stream.append(&block_hash);
    stream.append(&vrf_sortition_rlp);
    stream.append(&signature.as_slice());
    if let Some(weight) = weight {
        stream.append(&weight);
    }
    (stream.out().to_vec(), signature)
}

fn encode_vrf_sortition(period: u64, round: u64, step: u64, proof_byte: u8) -> Vec<u8> {
    let mut sortition = RlpStream::new_list(4);
    sortition.append(&period);
    sortition.append(&round);
    sortition.append(&step);
    sortition.append(&vec![proof_byte; VRF_SORTITION_PROOF_SIZE]);
    sortition.out().to_vec()
}

fn address_from_signing_key(signing_key: &SigningKey) -> H160 {
    let public_key = signing_key.verifying_key().to_sec1_point(false);
    let public_key_hash = keccak256(&public_key.as_bytes()[1..]);
    H160::from_slice(&public_key_hash.as_bytes()[12..])
}
mod proof_planning;
mod signature_recovery;
mod submission;
mod vote_decoding;
