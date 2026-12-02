//! Sortition threshold tuning helpers used by consensus.
//!
//! This module computes DAG efficiency and derives the next `threshold_upper`
//! value for sortition parameter updates.
//!
//! Scale and invariants:
//! - Efficiency values use fixed-point percent units where `100 == 1.00%`.
//! - `HUNDRED_PERCENT == 10000` represents `100.00%`.
//! - Inputs that violate basic invariants return `anyhow::Error`.
//! - Threshold clamping always enforces `threshold_upper_min..=u16::MAX`.

mod efficiency;
pub use efficiency::{calculate_dag_efficiency, decode_period_efficiency_counts};
mod parameters;

use anyhow::{Context, Result, ensure};
use ethereum_types::H256;
use rlp::{Decodable, DecoderError, Encodable, Rlp, RlpStream};
use rustaxa_storage::Storage;
use std::collections::{BTreeMap, VecDeque};
use std::ops::{Deref, DerefMut};
use std::sync::{Arc, Mutex, MutexGuard};

/// Fixed-point unit representing `1.00%`.
pub const ONE_PERCENT: u16 = 100;
/// Fixed-point unit representing `100.00%`.
pub const HUNDRED_PERCENT: u16 = 100 * ONE_PERCENT;
/// Minimum allowed VRF threshold upper bound used by the C++ config.
pub const THRESHOLD_UPPER_MIN_VALUE: u16 = 0x50;

const PBFT_BLOCK_POS_IN_PERIOD_DATA: usize = 0;
const DAG_BLOCKS_POS_IN_PERIOD_DATA: usize = 2;
const TRANSACTIONS_POS_IN_PERIOD_DATA: usize = 3;
const PBFT_PIVOT_DAG_BLOCK_HASH_POS: usize = 1;
const FINALIZED_DAG_BUNDLE_TRANSACTION_INDEXES_POS: usize = 1;

/// VRF selection parameters used by sortition.
///
/// The threshold is the upper bound accepted by VRF sortition. Runtime tuning
/// mutates only this field while preserving the VDF parameters configured at
/// genesis.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VrfParams {
    /// Upper bound of VRF selection.
    pub threshold_upper: u16,
}

/// VDF difficulty parameters carried alongside the VRF threshold.
///
/// These values are supplied by genesis configuration and are returned to C++
/// unchanged by the Rust sortition parameter manager.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VdfParams {
    /// Minimum VDF difficulty.
    pub difficulty_min: u16,
    /// Maximum VDF difficulty.
    pub difficulty_max: u16,
    /// Difficulty treated as stale by DAG block proposal.
    pub difficulty_stale: u16,
    /// Lambda upper bound used by VDF dynamic lambda logic.
    pub lambda_bound: u16,
}

/// Complete sortition parameters consumed by VDF sortition.
///
/// `vrf.threshold_upper` may be updated at runtime. `vdf` is preserved from
/// configuration and is not adjusted by the DAG efficiency controller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SortitionParams {
    /// VRF threshold selection parameters.
    pub vrf: VrfParams,
    /// VDF difficulty parameters.
    pub vdf: VdfParams,
}

impl From<SortitionParams> for rustaxa_vdf::sortition::LegacySortitionParams {
    fn from(params: SortitionParams) -> Self {
        Self {
            vrf_threshold_upper: params.vrf.threshold_upper,
            vdf_difficulty_min: params.vdf.difficulty_min,
            vdf_difficulty_max: params.vdf.difficulty_max,
            vdf_difficulty_stale: params.vdf.difficulty_stale,
            vdf_lambda_bound: params.vdf.lambda_bound,
        }
    }
}

/// Runtime sortition configuration.
///
/// The manager uses the interval settings to decide which non-empty PBFT
/// blocks contribute to efficiency samples and when a new VRF threshold change
/// must be emitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SortitionConfig {
    /// Current sortition parameters.
    pub params: SortitionParams,
    /// Number of historical changes retained for averaging and interpolation.
    pub changes_count_for_average: u16,
    /// Inclusive target DAG efficiency band in fixed-point percent units.
    pub dag_efficiency_targets: (u16, u16),
    /// Number of non-empty PBFT blocks between threshold updates.
    pub changing_interval: u16,
    /// Number of non-empty PBFT blocks sampled at the end of each interval.
    pub computation_interval: u16,
}

impl SortitionConfig {
    /// Builds the complete native sortition configuration from flat bootstrap values.
    ///
    /// Inputs preserve the CXX bootstrap scalars exactly; the returned value groups
    /// VRF, VDF, target-band, and interval facts without normalization. Invalid
    /// ranges remain visible to the native service's existing validation path.
    #[allow(
        clippy::too_many_arguments,
        reason = "The constructor receives the separate runtime sortition settings."
    )]
    pub fn from_runtime_values(
        threshold_upper: u16,
        difficulty_min: u16,
        difficulty_max: u16,
        difficulty_stale: u16,
        lambda_bound: u16,
        changes_count_for_average: u16,
        dag_efficiency_target_low: u16,
        dag_efficiency_target_high: u16,
        changing_interval: u16,
        computation_interval: u16,
    ) -> Self {
        Self {
            params: SortitionParams {
                vrf: VrfParams { threshold_upper },
                vdf: VdfParams {
                    difficulty_min,
                    difficulty_max,
                    difficulty_stale,
                    lambda_bound,
                },
            },
            changes_count_for_average,
            dag_efficiency_targets: (dag_efficiency_target_low, dag_efficiency_target_high),
            changing_interval,
            computation_interval,
        }
    }

    /// Returns the midpoint of the configured efficiency target band.
    pub fn target_efficiency(self) -> u16 {
        self.tuning_config().target_efficiency()
    }

    /// Returns the threshold tuning subset of this runtime configuration.
    pub fn tuning_config(self) -> SortitionTuningConfig {
        SortitionTuningConfig {
            dag_efficiency_targets: self.dag_efficiency_targets,
            threshold_upper_min: THRESHOLD_UPPER_MIN_VALUE,
        }
    }
}

/// One historical sortition parameter update.
///
/// The triplet captures which threshold was in effect for a period and the
/// observed interval efficiency associated with that update.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SortitionParamsChange {
    /// Consensus period at which this change became active.
    pub period: u64,
    /// Observed interval DAG efficiency in fixed-point percent units.
    pub interval_efficiency: u16,
    /// Upper threshold used for the corresponding configuration.
    pub threshold_upper: u16,
}

impl SortitionParamsChange {
    /// Builds the genesis/default change persisted when storage has no history.
    ///
    /// The change is active from period zero and uses the target efficiency so
    /// the first runtime update starts from configured genesis parameters.
    pub fn genesis_default(config: SortitionConfig) -> Self {
        Self {
            period: 0,
            interval_efficiency: config.target_efficiency(),
            threshold_upper: config.params.vrf.threshold_upper,
        }
    }

    /// Decodes one C++-compatible sortition parameter change RLP payload.
    ///
    /// The storage format is `[threshold_upper, period, interval_efficiency]`.
    pub fn from_rlp_bytes(bytes: &[u8]) -> Result<Self> {
        let rlp = Rlp::new(bytes);
        Self::decode(&rlp).context("decode sortition params change RLP")
    }

    /// Encodes this change using the storage format consumed by C++.
    pub fn to_rlp_bytes(self) -> Vec<u8> {
        rlp::encode(&self).to_vec()
    }
}

impl Encodable for SortitionParamsChange {
    fn rlp_append(&self, stream: &mut RlpStream) {
        stream.begin_list(3);
        stream.append(&self.threshold_upper);
        stream.append(&self.period);
        stream.append(&self.interval_efficiency);
    }
}

impl Decodable for SortitionParamsChange {
    fn decode(rlp: &Rlp<'_>) -> std::result::Result<Self, DecoderError> {
        Ok(Self {
            threshold_upper: rlp.val_at(0)?,
            period: rlp.val_at(1)?,
            interval_efficiency: rlp.val_at(2)?,
        })
    }
}

/// Configuration for threshold retuning.
///
/// `dag_efficiency_targets` is an inclusive `(low, high)` efficiency band.
/// Values inside the band preserve the current threshold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SortitionTuningConfig {
    /// Inclusive target band for efficiency `(low, high)` in fixed-point units.
    pub dag_efficiency_targets: (u16, u16),
    /// Minimum allowed threshold upper bound after clamping.
    pub threshold_upper_min: u16,
}

impl SortitionTuningConfig {
    /// Returns the midpoint of the configured efficiency target band.
    pub fn target_efficiency(self) -> u16 {
        self.dag_efficiency_targets
            .0
            .midpoint(self.dag_efficiency_targets.1)
    }
}

/// Canonical finalized-period facts consumed by sortition updates.
///
/// The values are decoded directly from period-data RLP: `has_pivot` reflects
/// the PBFT block's pivot hash, `unique_transactions` is the canonical period
/// transaction-list length, and `total_dag_transaction_refs` is the sum of all
/// finalized DAG transaction-index list lengths. Malformed or overflowing RLP
/// is rejected before any runtime mutation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PeriodEfficiencyCounts {
    pub has_pivot: bool,
    pub unique_transactions: u64,
    pub total_dag_transaction_refs: u64,
}

/// Stateful runtime manager for sortition parameter updates.
///
/// The manager mirrors the C++ `SortitionParamsManager` runtime state that is
/// needed by C++ callers: cached parameter changes, collected interval
/// efficiencies, ignored sample counter, and current VRF threshold.
///
/// Production Rust-mode constructors attach an `Arc<rustaxa_storage::Storage>`
/// so startup replay and period lookups use the native Rust storage module
/// directly. Compatibility/unit-test constructors leave storage detached and
/// operate only on explicit caller-provided facts.
#[derive(Clone)]
pub struct SortitionParamsManager {
    config: SortitionConfig,
    dag_efficiencies: VecDeque<u16>,
    ignored_efficiency_counter: u32,
    params_changes: VecDeque<SortitionParamsChange>,
    storage: Option<Arc<Storage>>,
}

/// Cloneable native owner of restored sortition runtime state.
///
/// Construction restores one [`SortitionParamsManager`] before publishing the
/// service. Clones share the same mutex-protected runtime, and every lock
/// failure maps to the stable `DAG_TRANSACTION_SERVICE_SORTITION_LOCK_POISONED`
/// error used by existing application composition.
#[derive(Clone)]
pub struct SortitionService {
    manager: Arc<Mutex<SortitionParamsManager>>,
}

impl SortitionService {
    /// Restores the production sortition runtime from native Rust storage.
    ///
    /// Invalid configuration, malformed persisted state, replay failures, and
    /// storage errors reject construction without publishing a partial owner.
    pub fn restore(config: SortitionConfig, storage: Arc<Storage>) -> Result<Self> {
        Ok(Self {
            manager: Arc::new(Mutex::new(SortitionParamsManager::from_storage(
                config, storage,
            )?)),
        })
    }

    /// Borrows the native sortition runtime under its serialization mutex.
    ///
    /// This temporary guard exists for DAG composition that must acquire locks
    /// in DAG-then-sortition order and keep the sampled parameters stable
    /// through cursor revalidation. It must not cross FinalChain, CXX, or other
    /// external executor calls.
    pub fn lock(&self) -> Result<SortitionServiceGuard<'_>> {
        Ok(SortitionServiceGuard(self.manager.lock().map_err(
            |_| anyhow::anyhow!("DAG_TRANSACTION_SERVICE_SORTITION_LOCK_POISONED"),
        )?))
    }
}

/// Temporary native guard for DAG/sortition atomic composition.
///
/// Callers acquire this only after the DAG mutex and before any transaction
/// mutex. Standalone sortition tasks may acquire it directly.
pub struct SortitionServiceGuard<'a>(MutexGuard<'a, SortitionParamsManager>);

impl Deref for SortitionServiceGuard<'_> {
    type Target = SortitionParamsManager;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for SortitionServiceGuard<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

/// Validates sortition runtime configuration before stateful use.
fn validate_sortition_config(config: SortitionConfig) -> Result<()> {
    ensure!(
        config.changes_count_for_average > 0,
        "changes_count_for_average must be greater than zero"
    );
    ensure!(
        config.changing_interval == 0 || config.computation_interval <= config.changing_interval,
        "computation_interval must not exceed changing_interval"
    );
    ensure!(
        config.dag_efficiency_targets.0 <= config.dag_efficiency_targets.1,
        "DAG efficiency target lower bound must not exceed upper bound"
    );
    Ok(())
}

/// Computes the next sortition `threshold_upper` candidate before clamping.
///
/// Behavior:
/// - If `efficiency` is inside the target band, returns `last_threshold_upper`.
/// - Otherwise applies a deviation-driven threshold delta.
/// - If enough historical points exist across the target, may blend with the
///   closest historical threshold to reduce oscillation.
///
/// Errors when `params_changes` is empty.
pub fn get_new_upper_range(
    efficiency: u16,
    last_threshold_upper: u16,
    params_changes: &[SortitionParamsChange],
    config: SortitionTuningConfig,
) -> Result<i32> {
    ensure!(
        !params_changes.is_empty(),
        "params_changes must not be empty"
    );

    if efficiency >= config.dag_efficiency_targets.0
        && efficiency <= config.dag_efficiency_targets.1
    {
        return Ok(last_threshold_upper as i32);
    }

    let target_efficiency = config.target_efficiency();
    let mut threshold_change = get_threshold_change(
        efficiency,
        target_efficiency,
        i32::from(last_threshold_upper),
    );
    let is_over_target_efficiency = efficiency >= target_efficiency;

    if !is_over_target_efficiency {
        threshold_change *= -1;
    }

    let efficiencies_to_upper_range = get_efficiencies_to_upper_range(
        efficiency,
        i32::from(last_threshold_upper),
        params_changes,
    );

    if efficiencies_to_upper_range.is_empty()
        || efficiencies_to_upper_range
            .last_key_value()
            .is_some_and(|(key, _)| *key < target_efficiency)
        || efficiencies_to_upper_range
            .first_key_value()
            .is_some_and(|(key, _)| *key >= target_efficiency)
    {
        return Ok(i32::from(last_threshold_upper) + threshold_change);
    }

    let closest_threshold = get_closest_threshold(
        &efficiencies_to_upper_range,
        target_efficiency,
        is_over_target_efficiency,
    )?;
    let is_over_last_threshold = closest_threshold >= i32::from(last_threshold_upper);

    if is_over_target_efficiency == is_over_last_threshold {
        Ok((closest_threshold + i32::from(last_threshold_upper)) / 2)
    } else {
        Ok(i32::from(last_threshold_upper) + threshold_change)
    }
}

/// Clamps a threshold candidate into `[threshold_upper_min, u16::MAX]`.
pub fn clamp_threshold_upper(new_upper_range: i32, config: SortitionTuningConfig) -> u16 {
    if new_upper_range < i32::from(config.threshold_upper_min) {
        config.threshold_upper_min
    } else if new_upper_range > i32::from(u16::MAX) {
        u16::MAX
    } else {
        new_upper_range as u16
    }
}

/// Computes threshold delta magnitude from efficiency deviation.
///
/// Larger deviations return larger steps. The sign is applied by caller.
fn get_threshold_change(efficiency: u16, target_efficiency: u16, current_threshold: i32) -> i32 {
    let deviation = if efficiency > target_efficiency {
        (u32::from(efficiency - target_efficiency) * 100
            / u32::from(HUNDRED_PERCENT - target_efficiency)) as u16
    } else if efficiency < target_efficiency {
        (u32::from(target_efficiency - efficiency) * 100 / u32::from(target_efficiency)) as u16
    } else {
        return 0;
    };

    if deviation < 20 {
        return current_threshold / 100;
    }
    if deviation < 40 {
        return i32::from(u16::MAX / 50);
    }
    i32::from(u16::MAX / 20)
}

/// Builds a map from observed efficiencies to prior threshold values.
///
/// Each point maps `params_changes[i].interval_efficiency` to
/// `params_changes[i - 1].threshold_upper`, and includes the current
/// `(efficiency, last_threshold_upper)` when history has at least two entries.
fn get_efficiencies_to_upper_range(
    efficiency: u16,
    last_threshold_upper: i32,
    params_changes: &[SortitionParamsChange],
) -> BTreeMap<u16, i32> {
    let mut efficiencies_to_upper_range = BTreeMap::new();

    for i in 1..params_changes.len() {
        efficiencies_to_upper_range.insert(
            params_changes[i].interval_efficiency,
            i32::from(params_changes[i - 1].threshold_upper),
        );
    }

    if params_changes.len() > 1 {
        efficiencies_to_upper_range.insert(efficiency, last_threshold_upper);
    }

    efficiencies_to_upper_range
}

/// Selects a historical threshold nearest to `target`.
///
/// For low-efficiency corrections (`is_over_target == false`), chooses from
/// `target..` first. For high-efficiency corrections, chooses from `..target`
/// first. Falls back to edge entries when the preferred side is missing.
///
/// Errors when `efficiencies` is empty.
fn get_closest_threshold(
    efficiencies: &BTreeMap<u16, i32>,
    target: u16,
    is_over_target: bool,
) -> Result<i32> {
    ensure!(!efficiencies.is_empty(), "efficiencies must not be empty");

    let closest = efficiencies
        .range(target..)
        .next()
        .or_else(|| efficiencies.last_key_value())
        .map(|(_, threshold)| *threshold);

    let mut closest = match closest {
        Some(value) => value,
        None => anyhow::bail!("efficiencies map has no threshold values"),
    };
    if is_over_target {
        closest = match efficiencies
            .range(..target)
            .next_back()
            .or_else(|| efficiencies.first_key_value())
            .map(|(_, threshold)| *threshold)
        {
            Some(value) => value,
            None => anyhow::bail!("efficiencies map has no threshold values"),
        };
    }

    Ok(closest)
}

#[cfg(test)]
mod tests;
