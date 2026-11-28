//! Loads finalized period metadata and checks replay ranges during startup.

use super::*;

/// Storage-backed facts for replaying one finalized period during PBFT manager startup.
///
/// Inputs:
/// - Loaded from `rustaxa-storage` by `load_pbft_manager_startup_replay_period`.
///
/// Outputs:
/// - `period_data_rlp` is the canonical legacy `PeriodData` payload.
/// - `finalized_dag_hashes` preserves the finalized DAG block order encoded in
///   the period data.
/// - `period_lambda` is the closest persisted dynamic lambda when requested by
///   the startup replay path.
///
/// Invariants and edge behavior:
/// - `found = false` means no period data was present; all payload fields are
///   empty/default.
/// - Malformed period data returns an error rather than falling back to C++
///   storage decoding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PbftManagerStartupReplayPeriod {
    /// Whether the requested period data exists in storage.
    pub found: bool,
    /// Canonical legacy `PeriodData` RLP bytes for C++ temporary sidecar materialization.
    pub period_data_rlp: Vec<u8>,
    /// Finalized DAG block hashes in persisted order.
    pub finalized_dag_hashes: Vec<H256>,
    /// Closest persisted dynamic lambda for this period, when requested and present.
    pub period_lambda: Option<u32>,
}

/// Startup replay range facts supplied by the compatibility shell.
///
/// Purpose:
/// - Moves startup range selection out of the PBFT manager overlay while
///   keeping FinalChain height, PBFT-chain size, and delegation-delay sourcing
///   at their current executor boundaries.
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

/// Rust-owned startup replay range plan.
///
/// Outputs:
/// - `finalization_*` covers finalized PBFT periods that FinalChain must replay.
/// - `recent_*` covers periods used to hydrate recently-finalized transaction
///   compatibility sidecars.
///
/// Invariants and edge behavior:
/// - Empty finalization ranges are represented by
///   `has_finalization_range = false`.
/// - Recent replay always has a bounded inclusive range when PBFT chain size is
///   nonzero, preserving legacy period `1` as the minimum.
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

/// Loads one finalized period needed by the PBFT manager startup replay from
/// native Rust storage.
///
/// Inputs:
/// - `storage`: native Rust storage handle.
/// - `period`: finalized PBFT period to replay.
/// - `load_period_lambda`: whether the caller needs the closest persisted
///   dynamic-lambda value for Cacti reward replay.
///
/// Outputs:
/// - `found = false` if the period data row is missing.
/// - Otherwise the canonical period data RLP, finalized DAG hashes decoded from
///   the period data, and optional period lambda.
///
/// Invariants and edge behavior:
/// - The helper only reads storage and derives hashes from canonical stored
///   bytes; C++ may still materialize temporary `PeriodData` objects from the
///   returned RLP while the live replay boundary remains transitional.
/// - Malformed period data is reported as an error so startup does not silently
///   route through legacy `DbStorage` decoding.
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

/// Plans the PBFT manager startup replay ranges from explicit live facts.
///
/// The C++ overlay still executes FinalChain replay and transaction-manager
/// hydration, but Rust now owns the range arithmetic and corrupted-fact
/// rejection. This keeps startup replay decisions with the long-lived PBFT
/// manager runtime rather than duplicating them in the compatibility shell.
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
    let mut hashes = Vec::with_capacity(dag_blocks_data.at(2)?.item_count()?);
    for position in 0..dag_blocks_data.at(2)?.item_count()? {
        hashes.push(keccak256(&bundle.canonical_block_rlp(position)?));
    }
    Ok(hashes)
}
