//! Historical vote counts for a descriptor-only Taraxa database.

use crate::native_session::frozen_eligibility::FinalizedEligibility;
use crate::{BoundConsensusApplication, ConsensusApplicationBootstrap};
use anyhow::{Result, ensure};
use rustaxa_storage::{ConcreteStateReader, Storage};
use rustaxa_types::FinalChainBlockNumber;
use rustaxa_types::concrete_state::ConcreteStateIdentity;
use std::path::Path;

impl BoundConsensusApplication {
    /// Reads the eligible vote total using the retained DPoS configuration and delayed header.
    pub fn legacy_eligible_total_vote_count(
        bootstrap: &ConsensusApplicationBootstrap,
        storage: &Storage,
        concrete_path: &Path,
        committed: ConcreteStateIdentity,
        requested_period: FinalChainBlockNumber,
    ) -> Result<u64> {
        ensure!(
            requested_period <= committed.period,
            "Requested vote period exceeds the finalized head"
        );
        let reader = ConcreteStateReader::open_read_only(concrete_path, committed)?;
        let (state, policy) = FinalizedEligibility::delayed(
            reader,
            storage,
            requested_period,
            &bootstrap.final_chain.rewards,
        )?;
        state.total_votes(&policy)
    }
}
