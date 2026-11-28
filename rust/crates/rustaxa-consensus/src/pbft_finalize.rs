//! Deterministic PBFT finalization intent planning.
//!
//! This module receives plain, C++-computed facts from the execute/finalize
//! boundary and returns a bridge-safe intent that captures runtime side-effects.
//! The planner remains side-effect-free. This module also owns the Rust storage
//! executor for planned finalization write intents: it applies ordered
//! finalization stages through `rustaxa-storage` batches without routing the
//! commit through C++ or bridge-owned batch ids.
//!
//! Inputs:
//! - `block_period`, `block_prev_hash`, `chain_last_hash`, `chain_last_period`:
//!   used only for deterministic candidate acceptance checks.
//! - `block_in_chain`: if true, the candidate was already written previously.
//! - `pivot_dag_anchor_hash`: determines anchored vs null-anchor behavior.
//! - `has_pillar_block` + `pillar_block_finalized`: controls acceptance of
//!   pillar-linked PBFT blocks in Ficus-era hardfork paths.
//! - certified-vote and dynamic-lambda facts let Rust prepare a storage-write
//!   intent that can be executed natively by Rust in the next slice.
//!
//! Outputs:
//! - `finalize_block`: whether the PBFT block should continue through execute/
//!   finalize side-effects.
//! - `anchor`: null-anchor vs anchored classification.
//! - `executed_pbft_block`: intent for setting the manager's executed flag.
//! - `cleanup`: a bounded cleanup intent used by C++ to schedule deterministic
//!   in-memory/storage-facing updates in a fixed order.
//! - `storage_write_intent`: the PBFT persistence command shape. C++ still
//!   applies the writes in this slice, but Rust owns the decision and facts.
//! - `status`: explicit decision status code for metrics/logging/telemetry.
use anyhow::{Context, Result};
use ethereum_types::H256;
use rlp::{Rlp, RlpStream};
use rustaxa_storage::{
    Column, ExtraRewardVotesGuard, Storage, StorageWriteBatch, StoredFinalizedRewardVoteCursor,
};
use rustaxa_types::pillar::PillarBlock;
use std::collections::HashSet;

use crate::sortition::SortitionParamsChange;

const APPLY_STATUS_APPLIED: u8 = 0;
const APPLY_STATUS_ALREADY_APPLIED_SAME_VALUES: u8 = 1;
const APPLY_STATUS_REJECTED_WRITE_SET: u8 = 2;
const APPLY_STATUS_MISSING_REQUIRED_PAYLOAD: u8 = 3;
const APPLY_STATUS_CONFLICTING_EXISTING_WRITE: u8 = 4;
const PBFT_MGR_FIELD_LAMBDA: u8 = 2;
const PBFT_MGR_STATUS_EXECUTED_BLOCK: u8 = 0;
const PBFT_TWO_T_PLUS_ONE_CERT_VOTED_TYPE: u8 = 1;
const SINGLE_VALUE_KEY: [u8; 4] = 0i32.to_le_bytes();
const APPEND_STAGE_PRIMARY_FINALIZATION: u8 = 0;
const APPEND_STAGE_DYNAMIC_LAMBDA: u8 = 1;
const APPEND_STAGE_EXECUTED_STATUS: u8 = 2;
const APPEND_STAGE_SORTITION_PARAMS_CHANGE: u8 = 3;
const APPEND_STAGE_REWARD_VOTES_RESET: u8 = 4;

mod dynamic_lambda;
mod intent;
mod live_mutation;
mod pillar;
mod primary_write;
mod resume;
mod runtime;
mod sidecar_writes;
mod storage;
mod write_intent;

#[cfg(test)]
mod tests;

pub use dynamic_lambda::{
    PbftDynamicLambdaConfig, PbftDynamicLambdaFact, PbftDynamicLambdaPlan,
    PbftFinalizationPeriodLambdaLookup, calc_blocks_per_year,
    load_pbft_finalization_last_period_lambda, plan_pbft_dynamic_lambda,
};
pub use intent::{
    PbftFinalizationAnchor, PbftFinalizationCleanupIntent, PbftFinalizationIntentFact,
    PbftFinalizationPlan, PbftFinalizationStatus, plan_pbft_finalization_intent,
};
pub use live_mutation::{
    PbftFinalizationLiveMutationReport, PbftFinalizationLiveMutationStatus,
    PbftFinalizationLiveMutationValidation, validate_pbft_finalization_live_mutation_report,
};
pub use pillar::{
    PbftFinalizationPillarPreflightAction, PbftFinalizationPillarPreflightFact,
    PbftFinalizationPillarPreflightPlan, PbftFinalizationPillarPreflightReport,
    PbftFinalizationPillarPreflightStatus, plan_pbft_finalization_pillar_preflight,
    report_pbft_finalization_pillar_preflight,
};
use primary_write::{append_pbft_finalized_period_storage_writes_impl, block_position_rlp};
pub use resume::{
    PbftFinalizationResumeFact, PbftFinalizationResumePlan, PbftFinalizationResumeStatus,
    inspect_pbft_finalization_resume, inspect_pbft_finalization_resume_fact,
    plan_pbft_finalization_resume,
};
pub use runtime::{
    PbftFinalizationRuntimeAction, PbftFinalizationRuntimeActionResult,
    PbftFinalizationRuntimePlan, PbftFinalizationRuntimeState, PbftFinalizationRuntimeStatus,
    PbftFinalizationRuntimeStep, next_pbft_finalization_runtime_action,
    plan_pbft_finalization_runtime, report_pbft_finalization_runtime_action,
    start_pbft_finalization_resume_runtime, start_pbft_finalization_runtime,
    successful_runtime_action_status_is_valid,
};
use sidecar_writes::{
    append_pbft_finalization_dynamic_lambda_storage_writes_impl,
    append_pbft_finalization_executed_status_storage_write_impl,
    append_pbft_finalization_reward_votes_reset_storage_write_impl,
    append_pbft_finalization_sortition_storage_write_impl,
};
#[cfg(test)]
use storage::append_pbft_finalization_storage_write;
#[cfg(test)]
pub use storage::{
    append_pbft_finalization_dynamic_lambda_storage_writes,
    append_pbft_finalization_executed_status_storage_write,
    append_pbft_finalized_period_storage_writes,
};
pub use storage::{apply_pbft_finalization_storage_writes, apply_pbft_reward_votes_reset_storage};
pub(crate) use storage::{
    apply_pbft_finalization_storage_writes_to_batch, apply_pbft_reward_votes_reset_storage_locked,
};
use storage::{
    apply_result, check_existing_value, sidecar_apply_result, unique_positioned_hash_count,
};
pub use write_intent::{
    PbftFinalizationPositionedHash, PbftFinalizationStorageWriteIntent,
    PbftFinalizationStorageWriteStage, PbftFinalizedPeriodApplyResult,
    PbftFinalizedPeriodApplyStatus, PbftRewardVotesResetStorageRequest,
};
