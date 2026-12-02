//! Restores the manager cursor and policy from durable state.

use super::*;

/// Stable status codes for PBFT manager runtime startup restore.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftManagerStartupRestoreStatus {
    /// Startup facts are valid and the runtime snapshot is usable.
    Ready,
    /// Startup facts are internally inconsistent or represent corrupted
    /// persisted manager state.
    InvalidFact,
}

impl PbftManagerStartupRestoreStatus {
    /// Stable bridge code for the startup restore status.
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Ready => 0,
            Self::InvalidFact => 1,
        }
    }
}

/// Persisted and configuration facts used to restore the PBFT manager runtime.
///
/// The fact bundle is deliberately scalar-only. Storage and bridge code read
/// persisted DB values, then Rust decides the normalized PBFT cursor and live
/// startup flags without materializing PBFT blocks, votes, network handles, or
/// FinalChain objects.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftManagerStartupRestoreFact {
    /// Current PBFT period at startup.
    pub current_period: u64,
    /// Persisted manager round, defaulted by storage compatibility to `1` when
    /// absent.
    pub persisted_round: u64,
    /// Persisted manager step, defaulted by storage compatibility to `1` when
    /// absent.
    pub persisted_step: u64,
    /// Whether the Cacti dynamic-lambda rules are active for
    /// `current_period - 1`.
    pub cacti_active_at_chain_size: bool,
    /// Persisted rounds-count dynamic-lambda accumulator.
    pub rounds_count_dynamic_lambda: u32,
    /// Persisted dynamic lambda manager field, defaulted by storage
    /// compatibility to `1` when absent.
    pub persisted_dynamic_lambda_ms: u32,
    /// Genesis PBFT lambda used before Cacti.
    pub genesis_lambda_ms: u32,
    /// Cacti maximum lambda used as live default before any finalized Cacti
    /// period has saved a dynamic lambda.
    pub cacti_lambda_max_ms: u32,
    /// Cacti non-round-one lambda.
    pub cacti_lambda_default_ms: u32,
    /// Persisted executed-block manager status.
    pub executed_pbft_block: bool,
    /// Persisted next-voted-value manager status.
    pub already_next_voted_value: bool,
    /// Persisted next-voted-null manager status.
    pub already_next_voted_null: bool,
}

/// Storage-backed PBFT manager startup configuration.
///
/// Purpose:
/// - Carries only non-storage startup configuration into the native Rust
///   storage restore path. Persisted manager fields and statuses are read
///   directly from `rustaxa-storage` by
///   `create_pbft_manager_runtime_from_storage`.
///
/// Inputs:
/// - `current_period` is the PBFT period observed by the C++ compatibility
///   shell at startup.
/// - Cacti and lambda fields are configuration facts that are not stored in
///   the PBFT manager storage columns.
///
/// Invariants and edge behavior:
/// - Lambda values must be nonzero. Invalid or corrupted persisted storage
///   facts are rejected with stable error labels from
///   `restore_pbft_manager_runtime`.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct PbftManagerStorageStartupFact {
    /// Current PBFT period at startup.
    pub current_period: u64,
    /// Whether the Cacti dynamic-lambda rules are active for
    /// `current_period - 1`.
    pub cacti_active_at_chain_size: bool,
    /// Genesis PBFT lambda used before Cacti.
    pub genesis_lambda_ms: u32,
    /// Cacti maximum lambda used as live default before any finalized Cacti
    /// period has saved a dynamic lambda.
    pub cacti_lambda_max_ms: u32,
    /// Cacti non-round-one lambda.
    pub cacti_lambda_default_ms: u32,
    pub cacti_block: u64,
    pub max_exponential_lambda_ms: u64,
    pub max_steps: u64,
    pub deadline_ms: u64,
    pub polling_interval_ms: u64,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub(super) struct PbftManagerStartupStep {
    pub(super) stored_round: Option<u32>,
    pub(super) stored_step: Option<u32>,
    pub(super) step: u32,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Default)]
pub(super) struct PbftManagerLifecyclePolicy {
    pub(super) cacti_block: u64,
    pub(super) genesis_lambda_ms: u64,
    pub(super) cacti_lambda_default_ms: u64,
    pub(super) max_exponential_lambda_ms: u64,
    pub(super) max_steps: u64,
    pub(super) deadline_ms: u64,
    pub(super) block_propagation_ms: Option<(u32, u32)>,
    pub(super) polling_interval_ms: u64,
}

fn reject_startup_restore(error_code: &str) -> PbftManagerRuntimeSnapshot {
    PbftManagerRuntimeSnapshot {
        status: PbftManagerStartupRestoreStatus::InvalidFact,
        state: PbftManagerRuntimeStateCode::Unknown,
        period: 0,
        round: 0,
        step: 0,
        current_round_lambda_ms: 0,
        next_step_time_ms: 0,
        rounds_count_dynamic_lambda: 0,
        dynamic_lambda_ms: 0,
        executed_pbft_block: false,
        already_next_voted_value: false,
        already_next_voted_null: false,
        broadcast_votes_counter: 0,
        rebroadcast_votes_counter: 0,
        broadcast_reward_votes_counter: 0,
        rebroadcast_reward_votes_counter: 0,
        has_cert_voted_block: false,
        cert_voted_block_period: 0,
        cert_voted_block_round: 0,
        cert_voted_block_hash: H256::zero(),
        persist_normalized_step: false,
        reset_second_finish_start: false,
        error_code: error_code.to_string(),
    }
}

/// Restores the Rust-owned PBFT manager runtime cursor from persisted facts.
///
/// The restored snapshot mirrors legacy startup semantics: missing round/step
/// default to one, steps below four restart in first-finish at step four, even
/// steps restart in first-finish, and odd steps restart in finish-polling. Cacti
/// dynamic lambda is restored from the persisted manager field after at least
/// one Cacti period has finalized; a default `1` value in that case is rejected
/// as corrupted storage to preserve the legacy safety check.
pub fn restore_pbft_manager_runtime(
    fact: PbftManagerStartupRestoreFact,
) -> PbftManagerRuntimeSnapshot {
    if fact.current_period == 0 || fact.persisted_round == 0 || fact.persisted_step == 0 {
        return reject_startup_restore("PBFT_MANAGER_STARTUP_INVALID_CURSOR");
    }
    if fact.genesis_lambda_ms == 0
        || fact.cacti_lambda_max_ms == 0
        || fact.cacti_lambda_default_ms == 0
    {
        return reject_startup_restore("PBFT_MANAGER_STARTUP_INVALID_LAMBDA_CONFIG");
    }

    let chain_size = fact.current_period.saturating_sub(1);
    let dynamic_lambda_ms = if fact.cacti_active_at_chain_size {
        if chain_size >= 1 {
            if fact.persisted_dynamic_lambda_ms == 1 {
                return reject_startup_restore("PBFT_MANAGER_STARTUP_MISSING_DYNAMIC_LAMBDA");
            }
            fact.persisted_dynamic_lambda_ms
        } else {
            fact.cacti_lambda_max_ms
        }
    } else {
        fact.cacti_lambda_max_ms
    };

    let current_round_lambda_ms = if fact.cacti_active_at_chain_size {
        if fact.persisted_round == 1 {
            dynamic_lambda_ms
        } else {
            fact.cacti_lambda_default_ms
        }
    } else {
        fact.genesis_lambda_ms
    };

    let (state, step, persist_normalized_step, reset_second_finish_start) =
        if fact.persisted_round == 1 && fact.persisted_step == 1 {
            (PbftManagerRuntimeStateCode::ValueProposal, 1, false, false)
        } else if fact.persisted_step < 4 {
            (PbftManagerRuntimeStateCode::Finish, 4, true, false)
        } else if fact.persisted_step.is_multiple_of(2) {
            (
                PbftManagerRuntimeStateCode::Finish,
                fact.persisted_step,
                false,
                false,
            )
        } else {
            (
                PbftManagerRuntimeStateCode::FinishPolling,
                fact.persisted_step,
                false,
                true,
            )
        };

    PbftManagerRuntimeSnapshot {
        status: PbftManagerStartupRestoreStatus::Ready,
        state,
        period: fact.current_period,
        round: fact.persisted_round,
        step,
        current_round_lambda_ms: u64::from(current_round_lambda_ms),
        next_step_time_ms: 0,
        rounds_count_dynamic_lambda: if fact.cacti_active_at_chain_size {
            fact.rounds_count_dynamic_lambda
        } else {
            0
        },
        dynamic_lambda_ms,
        executed_pbft_block: fact.executed_pbft_block,
        already_next_voted_value: fact.already_next_voted_value,
        already_next_voted_null: fact.already_next_voted_null,
        broadcast_votes_counter: 1,
        rebroadcast_votes_counter: 1,
        broadcast_reward_votes_counter: 1,
        rebroadcast_reward_votes_counter: 1,
        has_cert_voted_block: false,
        cert_voted_block_period: 0,
        cert_voted_block_round: 0,
        cert_voted_block_hash: H256::zero(),
        persist_normalized_step,
        reset_second_finish_start,
        error_code: String::new(),
    }
}

/// Creates a PBFT manager runtime from `rustaxa-storage` directly.
///
/// Purpose:
/// - Makes `rustaxa-consensus` the owner of PBFT manager startup storage
///   reads and normalization. The bridge may temporarily pass the shared
///   storage handle, but it no longer decides which storage rows form the
///   runtime snapshot.
///
/// Inputs:
/// - `storage` is the native Rust storage module.
/// - `fact` contains only live/config facts that are not stored in PBFT manager
///   columns.
///
/// Outputs:
/// - A Rust-owned PBFT manager runtime seeded from durable storage.
///
/// Invariants and edge behavior:
/// - Missing round/step/lambda fields preserve legacy compatibility defaults.
/// - If persisted step normalization is required, the normalized step is
///   written through `rustaxa-storage` before the returned runtime clears the
///   `persist_normalized_step` flag.
/// - Invalid startup facts return a stable error label and do not fall back to
///   C++ storage behavior.
pub fn create_pbft_manager_runtime_from_storage(
    storage: &Storage,
    fact: PbftManagerStorageStartupFact,
) -> Result<PbftManagerRuntime> {
    let mut runtime = prepare_pbft_manager_runtime_from_storage(storage, fact)?;
    runtime.persist_prepared_startup_step(storage)?;
    Ok(runtime)
}

pub(crate) fn prepare_pbft_manager_runtime_from_storage(
    storage: &Storage,
    fact: PbftManagerStorageStartupFact,
) -> Result<PbftManagerRuntime> {
    let pbft = storage.pbft();
    let stored_round = pbft.manager_field(PBFT_MGR_FIELD_ROUND)?;
    let stored_step = pbft.manager_field(PBFT_MGR_FIELD_STEP)?;
    let snapshot = restore_pbft_manager_runtime(PbftManagerStartupRestoreFact {
        current_period: fact.current_period,
        persisted_round: u64::from(stored_round.unwrap_or(1)),
        persisted_step: u64::from(stored_step.unwrap_or(1)),
        cacti_active_at_chain_size: fact.cacti_active_at_chain_size,
        rounds_count_dynamic_lambda: storage.metadata().rounds_count_dynamic_lambda()?,
        persisted_dynamic_lambda_ms: pbft.manager_field(PBFT_MGR_FIELD_LAMBDA)?.unwrap_or(1),
        genesis_lambda_ms: fact.genesis_lambda_ms,
        cacti_lambda_max_ms: fact.cacti_lambda_max_ms,
        cacti_lambda_default_ms: fact.cacti_lambda_default_ms,
        executed_pbft_block: pbft
            .manager_status(PBFT_MGR_STATUS_EXECUTED_BLOCK)?
            .unwrap_or(false),
        already_next_voted_value: pbft
            .manager_status(PBFT_MGR_STATUS_NEXT_VOTED_SOFT_VALUE)?
            .unwrap_or(false),
        already_next_voted_null: pbft
            .manager_status(PBFT_MGR_STATUS_NEXT_VOTED_NULL_BLOCK_HASH)?
            .unwrap_or(false),
    });

    if snapshot.status != PbftManagerStartupRestoreStatus::Ready {
        return Err(anyhow!(snapshot.error_code.clone()));
    }
    let mut runtime = PbftManagerRuntime::new(snapshot);
    if runtime.snapshot.persist_normalized_step {
        runtime.startup_step = Some(PbftManagerStartupStep {
            stored_round,
            stored_step,
            step: u32::try_from(runtime.snapshot.step)
                .map_err(|_| anyhow!("PBFT_MANAGER_STARTUP_NORMALIZED_STEP_OVERFLOW"))?,
        });
    }
    runtime.policy = PbftManagerLifecyclePolicy {
        cacti_block: fact.cacti_block,
        genesis_lambda_ms: u64::from(fact.genesis_lambda_ms),
        cacti_lambda_default_ms: u64::from(fact.cacti_lambda_default_ms),
        max_exponential_lambda_ms: fact.max_exponential_lambda_ms,
        max_steps: fact.max_steps,
        deadline_ms: fact.deadline_ms,
        block_propagation_ms: None,
        polling_interval_ms: fact.polling_interval_ms,
    };
    Ok(runtime)
}
