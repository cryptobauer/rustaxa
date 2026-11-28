//! Plans and reads the dynamic lambda and annualization facts.

use super::*;

/// Cacti dynamic-lambda configuration needed by the Rust planner.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct PbftDynamicLambdaConfig {
    /// Cacti hardfork activation period used by interval checks.
    pub cacti_block_num: u64,
    /// Minimum dynamic lambda for round 1.
    pub lambda_min: u32,
    /// Maximum dynamic lambda for round 1.
    pub lambda_max: u32,
    /// Default lambda used in rounds greater than 1.
    pub lambda_default: u32,
    /// Number of finalized blocks between possible lambda decreases.
    pub lambda_change_interval: u32,
    /// Milliseconds added or subtracted by one adjustment.
    pub lambda_change: u32,
    /// Approximate consensus delay used for blocks-per-year calculation.
    pub consensus_delay: u32,
    /// Pre-Cacti configured blocks-per-year value.
    pub dpos_blocks_per_year: u32,
}

/// Dynamic-lambda planner input for one PBFT finalization.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct PbftDynamicLambdaFact {
    /// Whether the finalized period is in the dynamic-lambda hardfork range.
    pub dynamic_lambda_active: bool,
    /// Finalized PBFT period.
    pub finalized_period: u64,
    /// Certified round for the finalized block.
    pub finalized_round: u64,
    /// Live rounds-count value before applying this finalization.
    pub pre_adjust_rounds_count_dynamic_lambda: u32,
    /// Live dynamic-lambda value before applying this finalization.
    pub pre_adjust_dynamic_lambda: u32,
    /// Cacti dynamic-lambda and reward-rate configuration.
    pub config: PbftDynamicLambdaConfig,
}

/// Rust-computed dynamic-lambda result for one PBFT finalization.
///
/// The result contains the lambda used by the finalized block, the reward-rate
/// blocks-per-year input for final-chain rewards, and the post-adjust live
/// lambda fields that the shim must assign before persisting the lambda stage.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftDynamicLambdaPlan {
    /// Whether dynamic-lambda persistence and live mutation should run.
    pub apply_dynamic_lambda_update: bool,
    /// Lambda used by the finalized block.
    pub period_lambda: u32,
    /// Blocks per year for reward calculation.
    pub blocks_per_year: u32,
    /// Post-adjust rounds-count live state.
    pub rounds_count_dynamic_lambda: u32,
    /// Post-adjust dynamic-lambda live state.
    pub dynamic_lambda: u32,
    /// True when the interval decrease branch changed lambda.
    pub decreased_dynamic_lambda: bool,
    /// True when the slow-round increase branch changed lambda.
    pub increased_dynamic_lambda: bool,
    /// Explicit status for invalid planner inputs.
    pub status: PbftFinalizationStatus,
}

/// Optional dynamic-lambda storage lookup for PBFT finalization planning.
///
/// Inputs:
/// - Produced by `load_pbft_finalization_last_period_lambda` over native
///   `rustaxa-storage`.
///
/// Outputs:
/// - `found = true` carries the closest persisted period lambda value.
/// - `found = false` means no prior period-lambda row exists.
///
/// Invariants and edge behavior:
/// - Decode/storage errors are returned by the loader; this type represents
///   only successful lookup absence/presence.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct PbftFinalizationPeriodLambdaLookup {
    /// Whether a closest prior period lambda was found.
    pub found: bool,
    /// The found lambda value, or zero when absent.
    pub value: u32,
}

/// Computes the block lambda and post-finalization dynamic-lambda state.
///
/// This is the Rust source of truth for the Cacti dynamic-lambda algorithm. It
/// does not read storage or mutate live state. Invalid config that would make
/// interval or reward-rate arithmetic undefined returns `ContractError`.
pub fn plan_pbft_dynamic_lambda(fact: PbftDynamicLambdaFact) -> PbftDynamicLambdaPlan {
    if !fact.dynamic_lambda_active {
        return PbftDynamicLambdaPlan {
            apply_dynamic_lambda_update: false,
            period_lambda: 0,
            blocks_per_year: fact.config.dpos_blocks_per_year,
            rounds_count_dynamic_lambda: fact.pre_adjust_rounds_count_dynamic_lambda,
            dynamic_lambda: fact.pre_adjust_dynamic_lambda,
            decreased_dynamic_lambda: false,
            increased_dynamic_lambda: false,
            status: PbftFinalizationStatus::Accepted,
        };
    }

    if fact.finalized_round == 0 || fact.config.lambda_change_interval == 0 {
        return dynamic_lambda_contract_error(fact);
    }

    let period_lambda = if fact.finalized_round == 1 {
        fact.pre_adjust_dynamic_lambda
    } else {
        fact.config.lambda_default
    };
    let Some(blocks_per_year) = calc_blocks_per_year(period_lambda, fact.config.consensus_delay)
    else {
        return dynamic_lambda_contract_error(fact);
    };
    if fact.finalized_round > u32::MAX as u64 {
        return dynamic_lambda_contract_error(fact);
    }
    let Some(mut rounds_count_dynamic_lambda) = fact
        .pre_adjust_rounds_count_dynamic_lambda
        .checked_add(fact.finalized_round as u32)
    else {
        return dynamic_lambda_contract_error(fact);
    };

    let mut dynamic_lambda = fact.pre_adjust_dynamic_lambda;
    let mut decreased_dynamic_lambda = false;
    let mut increased_dynamic_lambda = false;

    if is_dynamic_lambda_change_interval(
        fact.finalized_period,
        fact.config.cacti_block_num,
        fact.config.lambda_change_interval,
    ) {
        if rounds_count_dynamic_lambda == fact.config.lambda_change_interval
            && dynamic_lambda > fact.config.lambda_min
        {
            dynamic_lambda = dynamic_lambda
                .saturating_sub(fact.config.lambda_change)
                .max(fact.config.lambda_min);
            decreased_dynamic_lambda = true;
        }
        rounds_count_dynamic_lambda = 0;
    }

    if fact.finalized_round > 1 && dynamic_lambda < fact.config.lambda_max {
        dynamic_lambda = dynamic_lambda
            .saturating_add(fact.config.lambda_change)
            .min(fact.config.lambda_max);
        increased_dynamic_lambda = true;
    }

    PbftDynamicLambdaPlan {
        apply_dynamic_lambda_update: true,
        period_lambda,
        blocks_per_year,
        rounds_count_dynamic_lambda,
        dynamic_lambda,
        decreased_dynamic_lambda,
        increased_dynamic_lambda,
        status: PbftFinalizationStatus::Accepted,
    }
}

/// Loads the closest persisted dynamic lambda for PBFT finalization planning.
///
/// Inputs:
/// - `storage`: native `rustaxa-storage` handle.
/// - `period`: upper-bound period for the lookup; storage searches the closest
///   persisted lambda at or before this period.
///
/// Outputs:
/// - `found = true` carries the closest persisted period-lambda value.
/// - `found = false` means no period-lambda row exists at or before `period`.
///
/// Invariants and edge behavior:
/// - This is a read-only helper used while PBFT finalization still materializes
///   the surrounding plan in the C++ shim.
/// - Missing values are represented explicitly instead of being defaulted.
/// - Storage and decode errors are returned to the caller.
pub fn load_pbft_finalization_last_period_lambda(
    storage: &Storage,
    period: u64,
) -> Result<PbftFinalizationPeriodLambdaLookup> {
    Ok(match storage.metadata().period_lambda(period, true)? {
        Some(value) => PbftFinalizationPeriodLambdaLookup { found: true, value },
        None => PbftFinalizationPeriodLambdaLookup {
            found: false,
            value: 0,
        },
    })
}

fn dynamic_lambda_contract_error(fact: PbftDynamicLambdaFact) -> PbftDynamicLambdaPlan {
    PbftDynamicLambdaPlan {
        apply_dynamic_lambda_update: fact.dynamic_lambda_active,
        period_lambda: 0,
        blocks_per_year: fact.config.dpos_blocks_per_year,
        rounds_count_dynamic_lambda: fact.pre_adjust_rounds_count_dynamic_lambda,
        dynamic_lambda: fact.pre_adjust_dynamic_lambda,
        decreased_dynamic_lambda: false,
        increased_dynamic_lambda: false,
        status: PbftFinalizationStatus::ContractError,
    }
}

fn is_dynamic_lambda_change_interval(
    block_number: u64,
    cacti_block_num: u64,
    lambda_change_interval: u32,
) -> bool {
    lambda_change_interval == 1
        || (block_number > cacti_block_num
            && block_number.is_multiple_of(u64::from(lambda_change_interval)))
}

/// Computes the annualized finalized-block rate from the period's consensus
/// lambda and additional consensus delay, both in milliseconds.
///
/// Uses a fixed 365-day year and truncating integer division by `2 * lambda +
/// delay`, matching the existing finalization policy. This function has no
/// storage or runtime dependencies and does not validate hardfork activation or
/// the caller's lambda policy. Returns `None` for a zero denominator, checked
/// arithmetic failure, or a rate that cannot fit in `u32`.
pub fn calc_blocks_per_year(lambda_ms: u32, delay_ms: u32) -> Option<u32> {
    let expected_block_time = u64::from(lambda_ms)
        .checked_mul(2)?
        .checked_add(u64::from(delay_ms))?;
    if expected_block_time == 0 {
        return None;
    }
    let year_ms = 365_u64 * 24 * 60 * 60 * 1000;
    u32::try_from(year_ms / expected_block_time).ok()
}
