//! Historical vote counts for a descriptor-only Taraxa database.

use crate::native_session::frozen_eligibility::{EligibilityPolicy, FinalizedEligibility};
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
        let config = match reader.dpos_config_rlp_at(requested_period)? {
            Some(raw) => raw,
            None => {
                ensure!(
                    reader.dpos_config_rlp_at(u64::MAX.into())?.is_none(),
                    "Missing DPoS configuration at the handoff period"
                );
                bootstrap.final_chain.genesis_dpos_config_rlp()?
            }
        };
        let policy = EligibilityPolicy::from_config_rlp(
            &config,
            requested_period,
            &bootstrap.final_chain.rewards,
        )?;
        let state = FinalizedEligibility::at_header(reader, storage, policy.period.into())?;
        state.total_votes(&policy)
    }
}
