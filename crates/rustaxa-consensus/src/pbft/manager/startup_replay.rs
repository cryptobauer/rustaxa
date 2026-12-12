//! Loads finalized period metadata and checks replay ranges during startup.

use super::*;

/// A missing period has `found = false`. The lambda is optional even when the period
/// exists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PbftManagerStartupReplayPeriod {
    /// Whether the requested period data exists in storage.
    pub found: bool,
    /// Canonical period data for FinalChain replay.
    pub period_data_rlp: Vec<u8>,
    /// Finalized DAG block hashes in persisted order.
    pub finalized_dag_hashes: Vec<H256>,
    /// Closest persisted dynamic lambda for this period, when requested and present.
    pub period_lambda: Option<u32>,
}

/// Chain heights and policy used to select the startup replay ranges.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct PbftManagerStartupReplayRangeFact {
    /// Last block finalized by FinalChain at PBFT manager startup.
    pub final_chain_last_block: u64,
    /// Current PBFT chain size at startup.
    pub pbft_chain_size: u64,
    /// FinalChain delegation delay used for recently-finalized transaction hydration.
    pub delegation_delay: u64,
    /// Legacy multiplier for recently-finalized transaction replay coverage.
    pub recently_finalized_factor: u64,
}

/// The FinalChain range covers pending execution. The recent range restores finalized
/// transaction history.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftManagerStartupReplayRangePlan {
    /// Whether the plan is usable.
    pub accepted: bool,
    /// Whether FinalChain replay has at least one period.
    pub has_finalization_range: bool,
    /// Inclusive first period for FinalChain replay.
    pub finalization_from_period: u64,
    /// Inclusive last period for FinalChain replay.
    pub finalization_to_period: u64,
    /// Inclusive first period for recently-finalized transaction hydration.
    pub recent_from_period: u64,
    /// Inclusive last period for recently-finalized transaction hydration.
    pub recent_to_period: u64,
    /// Stable error code, empty on success.
    pub error_code: String,
}

/// Reads the period data and DAG hashes for replay. A missing period returns `found =
/// false`. The caller can request a lambda lookup.
pub fn load_pbft_manager_startup_replay_period(
    storage: &Storage,
    period: u64,
    load_period_lambda: bool,
) -> Result<PbftManagerStartupReplayPeriod> {
    let period_data_rlp = storage.period().data_raw(period)?;
    if period_data_rlp.is_empty() {
        return Ok(PbftManagerStartupReplayPeriod {
            found: false,
            period_data_rlp,
            finalized_dag_hashes: Vec::new(),
            period_lambda: None,
        });
    }

    let finalized_dag_hashes = finalized_dag_hashes_from_period_data(&period_data_rlp)
        .with_context(|| format!("PBFT_MANAGER_STARTUP_PERIOD_DATA_DAG_HASHES_INVALID:{period}"))?;
    let period_lambda = if load_period_lambda {
        storage.metadata().period_lambda(period, true)?
    } else {
        None
    };

    Ok(PbftManagerStartupReplayPeriod {
        found: true,
        period_data_rlp,
        finalized_dag_hashes,
        period_lambda,
    })
}

/// Derives replay ranges from the two chain heights and rejects a FinalChain height above
/// the PBFT head.
pub fn plan_pbft_manager_startup_replay_ranges(
    fact: PbftManagerStartupReplayRangeFact,
) -> PbftManagerStartupReplayRangePlan {
    if fact.final_chain_last_block > fact.pbft_chain_size {
        return PbftManagerStartupReplayRangePlan {
            accepted: false,
            has_finalization_range: false,
            finalization_from_period: 0,
            finalization_to_period: 0,
            recent_from_period: 0,
            recent_to_period: 0,
            error_code: "PBFT_MANAGER_STARTUP_REPLAY_FINAL_CHAIN_AHEAD".to_string(),
        };
    }

    if fact.pbft_chain_size == 0 {
        return PbftManagerStartupReplayRangePlan {
            accepted: true,
            has_finalization_range: false,
            finalization_from_period: 0,
            finalization_to_period: 0,
            recent_from_period: 1,
            recent_to_period: 0,
            error_code: String::new(),
        };
    }

    let finalization_from_period = fact.final_chain_last_block.saturating_add(1);
    let has_finalization_range = finalization_from_period <= fact.pbft_chain_size;
    let coverage = fact
        .recently_finalized_factor
        .saturating_mul(fact.delegation_delay);
    let recent_from_period = if fact.pbft_chain_size > coverage {
        fact.pbft_chain_size - coverage
    } else {
        1
    };

    PbftManagerStartupReplayRangePlan {
        accepted: true,
        has_finalization_range,
        finalization_from_period: if has_finalization_range {
            finalization_from_period
        } else {
            0
        },
        finalization_to_period: if has_finalization_range {
            fact.pbft_chain_size
        } else {
            0
        },
        recent_from_period,
        recent_to_period: fact.pbft_chain_size,
        error_code: String::new(),
    }
}

fn finalized_dag_hashes_from_period_data(period_data_rlp: &[u8]) -> Result<Vec<H256>> {
    let period_data = rlp::Rlp::new(period_data_rlp);
    let dag_blocks_data = period_data.at(2)?;
    if dag_blocks_data.is_empty() {
        return Ok(Vec::new());
    }
    let bundle = FinalizedDagBlockBundleRlp::new(dag_blocks_data.as_raw());
    bundle
        .canonical_blocks()?
        .map(|block| Ok(keccak256(&block?)))
        .collect()
}
