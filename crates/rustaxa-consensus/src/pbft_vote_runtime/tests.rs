//! Builds signed votes, chain rows and validation results for vote recovery tests.

mod admission;
mod payloads;
mod restore;
mod reward_cursor;
mod reward_selection;
mod reward_service;
mod service;

use super::*;

use crate::pbft_finalize::PbftFinalizedPeriodApplyStatus;

use crate::pbft_vote_event::PbftVoteEventFactFlags;

use crate::pbft_vote_generation::{PbftVoteGenerationInput, generate_pbft_vote};

use crate::pbft_vote_validation::{PbftVoteValidationExternalFacts, validate_canonical_pbft_vote};

use crate::verified_votes::{PbftVoteType, VerifiedVote};

use ethereum_types::H160;

use k256::ecdsa::SigningKey;

use rlp::RlpStream;

use rustaxa_storage::{Config, Storage};

use rustaxa_vdf::vrf;

use std::sync::Arc;

use tiny_keccak::{Hasher, Keccak};

const NODE_SECRET: [u8; 32] = [0x35; 32];

const NODE_SECRET_TWO: [u8; 32] = [0x42; 32];

const VRF_SECRET: [u8; 64] = [
    0x90, 0xf5, 0x9a, 0x7e, 0xe7, 0xa3, 0x92, 0xc8, 0x11, 0xc5, 0xd2, 0x99, 0xb5, 0x57, 0xa4, 0xe0,
    0x9e, 0x61, 0x0d, 0xe7, 0xd1, 0x09, 0xd6, 0xb3, 0xfc, 0xb1, 0x9a, 0xb8, 0xd5, 0x1c, 0x9a, 0x0d,
    0x93, 0x1f, 0x5e, 0x7d, 0xb0, 0x7c, 0x99, 0x69, 0xe4, 0x38, 0xdb, 0x7e, 0x28, 0x7e, 0xab, 0xba,
    0xac, 0xa4, 0x9c, 0xa4, 0x14, 0xf5, 0xf3, 0xa4, 0x02, 0xea, 0x69, 0x97, 0xad, 0xe4, 0x00, 0x81,
];

fn voter_from_secret(secret: &[u8; 32]) -> [u8; 20] {
    let key = SigningKey::from_slice(secret).unwrap();
    let public_key = key.verifying_key().to_sec1_point(false);
    let mut output = [0_u8; 32];
    let mut hasher = Keccak::v256();
    hasher.update(&public_key.as_bytes()[1..]);
    hasher.finalize(&mut output);
    output[12..].try_into().unwrap()
}

fn vote_rlp_from_secret(block_hash: [u8; 32], step: u64, node_secret: [u8; 32]) -> Vec<u8> {
    vote_rlp_for(block_hash, 12, 2, step, node_secret)
}

fn vote_rlp_for(
    block_hash: [u8; 32],
    period: u64,
    round: u64,
    step: u64,
    node_secret: [u8; 32],
) -> Vec<u8> {
    generate_pbft_vote(PbftVoteGenerationInput {
        block_hash: block_hash.into(),
        vote_type: PbftVoteType::Cert,
        period,
        round,
        step,
        node_secret,
        vrf_secret: VRF_SECRET,
        expected_voter: voter_from_secret(&node_secret).into(),
        expected_vrf_public_key: vrf::public_key_from_secret(&VRF_SECRET).unwrap(),
    })
    .unwrap()
    .vote_rlp
}

fn vote_rlp(block_hash: [u8; 32], step: u64) -> Vec<u8> {
    vote_rlp_from_secret(block_hash, step, NODE_SECRET)
}

fn write_legacy_pbft_head(storage: &Storage, size: u64, block_hash: H256) {
    let json = format!(
        r#"{{"head_hash":"{:#x}","size":{},"non_empty_size":{},"last_pbft_block_hash":"{:#x}"}}"#,
        H256::zero(),
        size,
        size,
        block_hash
    );
    storage
        .pbft()
        .write_head(H256::zero(), json.as_bytes())
        .unwrap();
}

fn write_finalized_pbft_block(storage: &Storage, period: u64) -> H256 {
    write_mapped_pbft_block(storage, period, period)
}

fn write_mapped_pbft_block(storage: &Storage, embedded_period: u64, mapped_period: u64) -> H256 {
    let mut block = RlpStream::new_list(8);
    block.append(&H256::zero());
    block.append(&H256::from([0x77; 32]));
    block.begin_list(0);
    block.begin_list(0);
    block.append(&embedded_period);
    block.append(&0_u64);
    block.append(&0_u64);
    block.append(&Vec::<u8>::new());
    let block = block.out().to_vec();
    let block_hash = PbftBlockLink::try_from(SignedPbftBlockRlp::new(&block))
        .unwrap()
        .block_hash;
    let mut period_data = RlpStream::new_list(4);
    period_data.append_raw(&block, 1);
    period_data.begin_list(0);
    period_data.begin_list(0);
    period_data.begin_list(0);
    storage
        .period()
        .write(mapped_period, &period_data.out())
        .unwrap();
    storage
        .period()
        .write_pbft_period(block_hash, mapped_period)
        .unwrap();
    block_hash
}

fn validation(vote_rlp: &[u8]) -> PbftCanonicalVoteValidation {
    validate_canonical_pbft_vote(vote_rlp, validation_facts()).unwrap()
}

fn validation_facts() -> PbftVoteValidationExternalFacts {
    PbftVoteValidationExternalFacts {
        voter_dpos_ready: true,
        voter_dpos_vote_count: 40,
        total_dpos_ready: true,
        total_dpos_vote_count: 100,
        future_dpos_state: false,
        unknown_error: false,
        vrf_key_ready: true,
        has_vrf_key: true,
        vrf_public_key: vrf::public_key_from_secret(&VRF_SECRET).unwrap(),
        strict_vrf: true,
        committee_size: 100,
        number_of_proposers: 20,
        has_preverified_weight: false,
        preverified_weight: 0,
    }
}

fn flags() -> PbftVoteEventFactFlags {
    PbftVoteEventFactFlags {
        vote_already_known: false,
        carries_proposed_block: true,
        valid_stale_reward_vote: false,
    }
}

fn stale_reward_flags() -> PbftVoteEventFactFlags {
    PbftVoteEventFactFlags {
        valid_stale_reward_vote: true,
        ..flags()
    }
}

fn context(threshold: Option<u64>) -> PbftVoteProgressContext {
    PbftVoteProgressContext {
        current_period: 12,
        current_round: 2,
        max_future_period_delta: 0,
        two_t_plus_one_threshold: threshold,
        require_proposed_block_sidecar: false,
        slashing_enabled: true,
    }
}

fn threshold_fact(has_total_dpos_votes_count: bool) -> PbftTwoTPlusOneThresholdFact {
    PbftTwoTPlusOneThresholdFact {
        pbft_period: 12,
        vote_type: PbftVoteType::Cert,
        current_pbft_chain_size: 12,
        committee_size: 100,
        number_of_proposers: 20,
        has_total_dpos_votes_count,
        total_dpos_votes_count: if has_total_dpos_votes_count { 100 } else { 0 },
        future_dpos_state: false,
        unknown_error: false,
    }
}
