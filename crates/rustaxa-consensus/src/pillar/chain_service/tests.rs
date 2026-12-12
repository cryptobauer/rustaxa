//! Stored anchor and validator count fixtures for pillar chain tests.

mod anchor_publication;
mod block_planning;
mod restore;

use super::*;

use crate::pillar::chain::save_finalized_pillar_block_storage;

use rustaxa_storage::{Config, Storage};

use rustaxa_types::pillar::CurrentPillarBlockDataDb;

use std::path::PathBuf;

fn temp_storage(name: &str) -> Arc<Storage> {
    let path: PathBuf = crate::test_paths::new_path(name);
    Arc::new(Storage::new(Config::new(path)).expect("storage opens"))
}

fn pillar_block(period: u64, previous_pillar_block_hash: H256) -> PillarBlock {
    PillarBlock {
        period,
        state_root: H256::from_low_u64_be(1),
        previous_pillar_block_hash,
        bridge_root: H256::from_low_u64_be(2),
        epoch: 3.into(),
        validator_vote_count_changes: Vec::new(),
    }
}

fn current_data(block: PillarBlock, vote_counts: Vec<PillarValidatorVoteCount>) -> Vec<u8> {
    CurrentPillarBlockDataDb {
        pillar_block: block,
        vote_counts: vote_counts
            .into_iter()
            .map(|value| rustaxa_types::pillar::ValidatorVoteCount {
                address: value.address,
                vote_count: value.vote_count,
            })
            .collect(),
    }
    .encode_rlp()
}
