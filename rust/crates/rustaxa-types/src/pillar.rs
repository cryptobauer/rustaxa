//! Pillar blocks, votes, and compatibility records used across the node.

use anyhow::{Result, ensure};
use ethereum_types::{H256, U256};
use tiny_keccak::{Hasher, Keccak};

mod block;
mod data;
mod vote;

#[cfg(test)]
mod tests;

pub use block::{PillarBlock, ValidatorVoteCountChange};
pub use data::{CurrentPillarBlockDataDb, PillarBlockData, RawPillarBlockData, ValidatorVoteCount};
pub use vote::{
    PillarVote, decode_optimized_pillar_votes_bundle_rlp, encode_optimized_pillar_votes_bundle_rlp,
};

const WORD_SIZE: usize = 32;

fn u256_word(value: U256) -> [u8; WORD_SIZE] {
    value.to_big_endian()
}

fn u64_word(word: &[u8]) -> Result<u64> {
    ensure!(word.len() == WORD_SIZE, "uint64 word must be 32 bytes");
    ensure!(
        word[..WORD_SIZE - 8].iter().all(|byte| *byte == 0),
        "uint64 word has non-zero high bytes"
    );
    let mut low = [0u8; 8];
    low.copy_from_slice(&word[WORD_SIZE - 8..]);
    Ok(u64::from_be_bytes(low))
}

fn keccak256(data: &[u8]) -> H256 {
    let mut out = [0u8; WORD_SIZE];
    let mut hasher = Keccak::v256();
    hasher.update(data);
    hasher.finalize(&mut out);
    H256(out)
}
