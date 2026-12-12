//! Builds vote identities for uniqueness, threshold and cleanup tests.

use super::*;

fn h256(v: u64) -> H256 {
    H256::from_low_u64_be(v)
}

fn h160(v: u64) -> H160 {
    H160::from_low_u64_be(v)
}

#[allow(
    clippy::too_many_arguments,
    reason = "The fixture sets each vote field so tests can vary one field at a time."
)]
fn vote(
    vote_hash: u64,
    block_hash: u64,
    voter: u64,
    period: u64,
    round: u64,
    step: u64,
    vote_type: PbftVoteType,
    weight: u64,
) -> VerifiedVote {
    VerifiedVote::new(
        h256(vote_hash),
        h256(block_hash),
        h160(voter),
        period,
        round,
        step,
        vote_type,
        weight,
    )
    .unwrap()
}

mod admission;
mod benchmark;
mod queries;
mod thresholds;
