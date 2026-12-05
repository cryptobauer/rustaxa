use super::{PillarBlock, PillarVote, ValidatorVoteCountChange, WORD_SIZE};
use crate::crypto::keccak256;
use ethereum_types::{H160, H256};
use k256::ecdsa::signature::hazmat::PrehashSigner;

mod block;
mod data;
mod vote;

const SIGNATURE_SIZE: usize = 65;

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

fn signature(byte: u8, recovery_id: u8) -> [u8; SIGNATURE_SIZE] {
    let mut signature = [byte; SIGNATURE_SIZE];
    signature[64] = recovery_id;
    signature
}

fn signed_pillar_vote(seed: u8, period: u64, block_hash: H256) -> (PillarVote, H160) {
    use k256::ecdsa::SigningKey;

    let signing_key = SigningKey::from_slice(&[seed; WORD_SIZE]).unwrap();
    let mut vote = PillarVote {
        period,
        block_hash,
        signature: [0u8; SIGNATURE_SIZE],
    };
    let (signature, recovery_id) = signing_key
        .sign_prehash(vote.hash(false).as_bytes())
        .unwrap();
    let signature_bytes = signature.to_bytes();
    vote.signature[..2 * WORD_SIZE].copy_from_slice(&signature_bytes);
    vote.signature[64] = recovery_id.to_byte();

    let verifying_key = signing_key.verifying_key();
    let public_key = verifying_key.to_sec1_point(false);
    let public_key_hash = keccak256(&public_key.as_bytes()[1..]);
    let voter = H160::from_slice(&public_key_hash.as_bytes()[12..]);

    (vote, voter)
}

fn pillar_fixture() -> PillarBlock {
    PillarBlock {
        period: 11,
        state_root: H256::from_low_u64_be(22),
        previous_pillar_block_hash: H256::from_low_u64_be(33),
        bridge_root: H256::from_low_u64_be(44),
        epoch: 55.into(),
        validator_vote_count_changes: vec![
            ValidatorVoteCountChange {
                address: H160::from_low_u64_be(1),
                vote_count_change: -1,
            },
            ValidatorVoteCountChange {
                address: H160::from_low_u64_be(2),
                vote_count_change: 2,
            },
            ValidatorVoteCountChange {
                address: H160::from_low_u64_be(3),
                vote_count_change: -3,
            },
            ValidatorVoteCountChange {
                address: H160::from_low_u64_be(4),
                vote_count_change: 4,
            },
            ValidatorVoteCountChange {
                address: H160::from_low_u64_be(5),
                vote_count_change: -5,
            },
        ],
    }
}
