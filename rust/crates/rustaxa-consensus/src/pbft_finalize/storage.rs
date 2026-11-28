//! Dispatches finalization storage stages and commits one native batch.

use super::*;

/// Appends one explicit PBFT finalization persistence stage to a Rust-owned batch.
///
/// This is an internal stage dispatcher for `apply_pbft_finalization_storage_writes`;
/// external callers must use the apply API so batch ownership stays in this module.
pub(super) fn append_pbft_finalization_storage_write(
    storage: &Storage,
    batch: &mut StorageWriteBatch,
    write_set: &PbftFinalizationStorageWriteIntent,
    stage: PbftFinalizationStorageWriteStage,
) -> Result<PbftFinalizedPeriodApplyResult> {
    match stage.stage {
        APPEND_STAGE_PRIMARY_FINALIZATION => {
            append_pbft_finalized_period_storage_writes_impl(storage, batch, write_set, &stage)
        }
        APPEND_STAGE_DYNAMIC_LAMBDA => append_pbft_finalization_dynamic_lambda_storage_writes_impl(
            storage,
            batch,
            write_set,
            stage.rounds_count_dynamic_lambda,
            stage.dynamic_lambda,
        ),
        APPEND_STAGE_EXECUTED_STATUS => {
            append_pbft_finalization_executed_status_storage_write_impl(storage, batch, write_set)
        }
        APPEND_STAGE_SORTITION_PARAMS_CHANGE => {
            append_pbft_finalization_sortition_storage_write_impl(storage, batch, write_set, &stage)
        }
        APPEND_STAGE_REWARD_VOTES_RESET => {
            append_pbft_finalization_reward_votes_reset_storage_write_impl(
                storage, batch, write_set, &stage,
            )
        }
        _ => Ok(sidecar_apply_result(
            PbftFinalizedPeriodApplyStatus::RejectedWriteSet,
            write_set,
            "PBFT_FINALIZE_UNKNOWN_STORAGE_WRITE_STAGE",
        )),
    }
}

/// Applies one or more PBFT finalization persistence stages in a Rust-owned batch.
pub fn apply_pbft_finalization_storage_writes(
    storage: &Storage,
    write_set: &PbftFinalizationStorageWriteIntent,
    mut stages: Vec<PbftFinalizationStorageWriteStage>,
    sync: bool,
) -> Result<PbftFinalizedPeriodApplyResult> {
    if stages.is_empty() {
        return Ok(sidecar_apply_result(
            PbftFinalizedPeriodApplyStatus::RejectedWriteSet,
            write_set,
            "PBFT_FINALIZE_NO_STORAGE_WRITE_STAGES",
        ));
    }

    let contains_reward_votes_reset = stages.iter().any(|stage| {
        stage.stage == APPEND_STAGE_REWARD_VOTES_RESET && stage.has_reward_votes_reset
    });
    let _extra_reward_guard = if contains_reward_votes_reset {
        Some(storage.lock_extra_reward_votes()?)
    } else {
        None
    };
    if _extra_reward_guard.is_some() {
        let hashes = storage
            .pbft()
            .extra_reward_vote_records()?
            .into_iter()
            .map(|record| record.vote_hash)
            .collect::<Vec<_>>();
        for stage in &mut stages {
            if stage.has_reward_votes_reset {
                stage.extra_reward_vote_hashes = hashes.clone();
            }
        }
    }

    let mut batch = storage.create_write_batch();
    let mut result =
        apply_pbft_finalization_storage_writes_to_batch(storage, &mut batch, write_set, stages)?;

    if result.status.is_success() {
        if contains_reward_votes_reset {
            result.reward_votes_reset_generation = _extra_reward_guard
                .as_ref()
                .expect("reward reset acquires the extra-vote guard")
                .commit_reset_batch(batch, sync)
                .context("PBFT_FINALIZE_COMMIT_REWARD_RESET_BATCH")?;
        } else {
            storage
                .commit_write_batch_with_sync(batch, sync)
                .context("PBFT_FINALIZE_COMMIT_APPLY_BATCH")?;
        }
    }

    Ok(result)
}

/// Applies reward-vote reset persistence in one Rust-owned storage batch.
///
/// Inputs:
/// - `storage`: native Rust storage handle.
/// - `request`: certified-vote identity and canonical bundle RLP.
/// - `sync`: commit sync flag passed to `rustaxa-storage`.
///
/// Behavior:
/// - builds the narrow finalization write intent and reward-vote reset payload
///   internally so compatibility callers do not expose generic stage DTOs.
/// - validates the bundle shape and idempotency through the same Rust helper as
///   PBFT finalization.
/// - commits bundle replacement and extra-vote removals atomically.
pub fn apply_pbft_reward_votes_reset_storage(
    storage: &Storage,
    request: PbftRewardVotesResetStorageRequest,
    sync: bool,
) -> Result<PbftFinalizedPeriodApplyResult> {
    let guard = storage.lock_extra_reward_votes()?;
    apply_pbft_reward_votes_reset_storage_locked(storage, &guard, request, sync)
}

/// Applies a reward-vote reset while the caller retains reset serialization.
///
/// The caller-provided guard must remain alive through any related in-memory
/// publication. This variant lets a lock-owning native service keep admission,
/// durable reset replacement, provenance generation, and live cursor
/// publication in one continuous runtime-then-storage critical section.
pub(crate) fn apply_pbft_reward_votes_reset_storage_locked(
    storage: &Storage,
    guard: &ExtraRewardVotesGuard<'_>,
    request: PbftRewardVotesResetStorageRequest,
    sync: bool,
) -> Result<PbftFinalizedPeriodApplyResult> {
    let write_set = PbftFinalizationStorageWriteIntent {
        reset_reward_votes: true,
        block_period: request.period,
        pbft_block_hash: request.block_hash,
        reward_vote_period: request.period,
        reward_vote_round: request.round,
        reward_vote_step: request.step,
        reward_vote_block_hash: request.block_hash,
        ..PbftFinalizationStorageWriteIntent::reject()
    };
    let stage = PbftFinalizationStorageWriteStage {
        stage: APPEND_STAGE_REWARD_VOTES_RESET,
        has_reward_votes_reset: true,
        reward_votes_bundle_rlp: request.reward_votes_bundle_rlp,
        extra_reward_vote_hashes: storage
            .pbft()
            .extra_reward_vote_records()?
            .into_iter()
            .map(|record| record.vote_hash)
            .collect(),
        ..PbftFinalizationStorageWriteStage::default()
    };
    let mut batch = storage.create_write_batch();
    let mut result = apply_pbft_finalization_storage_writes_to_batch(
        storage,
        &mut batch,
        &write_set,
        vec![stage],
    )?;
    if result.status.is_success() {
        result.reward_votes_reset_generation = guard
            .commit_reset_batch(batch, sync)
            .context("PBFT_FINALIZE_COMMIT_REWARD_RESET_BATCH")?;
    }
    Ok(result)
}

/// Appends primary finalized-period writes to a Rust-owned batch.
#[cfg(test)]
pub fn append_pbft_finalized_period_storage_writes(
    storage: &Storage,
    batch: &mut StorageWriteBatch,
    write_set: &PbftFinalizationStorageWriteIntent,
) -> Result<PbftFinalizedPeriodApplyResult> {
    append_pbft_finalized_period_storage_writes_impl(
        storage,
        batch,
        write_set,
        &PbftFinalizationStorageWriteStage::default(),
    )
}

/// Appends dynamic-lambda persistence writes to a Rust-owned batch.
#[cfg(test)]
pub fn append_pbft_finalization_dynamic_lambda_storage_writes(
    storage: &Storage,
    batch: &mut StorageWriteBatch,
    write_set: &PbftFinalizationStorageWriteIntent,
    rounds_count_dynamic_lambda: u32,
    dynamic_lambda: u32,
) -> Result<PbftFinalizedPeriodApplyResult> {
    append_pbft_finalization_dynamic_lambda_storage_writes_impl(
        storage,
        batch,
        write_set,
        rounds_count_dynamic_lambda,
        dynamic_lambda,
    )
}

/// Appends executed-status persistence writes to a Rust-owned batch.
#[cfg(test)]
pub fn append_pbft_finalization_executed_status_storage_write(
    storage: &Storage,
    batch: &mut StorageWriteBatch,
    write_set: &PbftFinalizationStorageWriteIntent,
) -> Result<PbftFinalizedPeriodApplyResult> {
    append_pbft_finalization_executed_status_storage_write_impl(storage, batch, write_set)
}

pub(crate) fn apply_pbft_finalization_storage_writes_to_batch(
    storage: &Storage,
    batch: &mut StorageWriteBatch,
    write_set: &PbftFinalizationStorageWriteIntent,
    stages: Vec<PbftFinalizationStorageWriteStage>,
) -> Result<PbftFinalizedPeriodApplyResult> {
    let mut combined = sidecar_apply_result(
        PbftFinalizedPeriodApplyStatus::AlreadyAppliedSameValues,
        write_set,
        "",
    );

    for stage in stages {
        let result = append_pbft_finalization_storage_write(storage, batch, write_set, stage)?;
        if !result.status.is_success() {
            return Ok(result);
        }
        combined = merge_apply_results(combined, result, write_set);
    }
    Ok(combined)
}

pub(super) fn apply_result(
    status: PbftFinalizedPeriodApplyStatus,
    write_set: &PbftFinalizationStorageWriteIntent,
    dag_index_writes: usize,
    transaction_location_writes: usize,
    error_code: &str,
) -> PbftFinalizedPeriodApplyResult {
    PbftFinalizedPeriodApplyResult {
        status,
        wrote_pbft_head: status != PbftFinalizedPeriodApplyStatus::RejectedWriteSet
            && status != PbftFinalizedPeriodApplyStatus::MissingRequiredPayload
            && status != PbftFinalizedPeriodApplyStatus::ConflictingExistingWrite
            && write_set.persist_pbft_head,
        wrote_period_data: status != PbftFinalizedPeriodApplyStatus::RejectedWriteSet
            && status != PbftFinalizedPeriodApplyStatus::MissingRequiredPayload
            && status != PbftFinalizedPeriodApplyStatus::ConflictingExistingWrite
            && write_set.persist_period_data,
        dag_index_writes,
        transaction_location_writes,
        block_period: write_set.block_period,
        pbft_block_hash: write_set.pbft_block_hash,
        reward_votes_reset_generation: 0,
        error_code: error_code.to_string(),
    }
}

pub(super) fn sidecar_apply_result(
    status: PbftFinalizedPeriodApplyStatus,
    write_set: &PbftFinalizationStorageWriteIntent,
    error_code: &str,
) -> PbftFinalizedPeriodApplyResult {
    PbftFinalizedPeriodApplyResult {
        status,
        wrote_pbft_head: false,
        wrote_period_data: false,
        dag_index_writes: 0,
        transaction_location_writes: 0,
        block_period: write_set.block_period,
        pbft_block_hash: write_set.pbft_block_hash,
        reward_votes_reset_generation: 0,
        error_code: error_code.to_string(),
    }
}

fn merge_apply_results(
    combined: PbftFinalizedPeriodApplyResult,
    next: PbftFinalizedPeriodApplyResult,
    write_set: &PbftFinalizationStorageWriteIntent,
) -> PbftFinalizedPeriodApplyResult {
    let status = if combined.status == PbftFinalizedPeriodApplyStatus::Applied
        || next.status == PbftFinalizedPeriodApplyStatus::Applied
    {
        PbftFinalizedPeriodApplyStatus::Applied
    } else {
        PbftFinalizedPeriodApplyStatus::AlreadyAppliedSameValues
    };

    PbftFinalizedPeriodApplyResult {
        status,
        wrote_pbft_head: combined.wrote_pbft_head || next.wrote_pbft_head,
        wrote_period_data: combined.wrote_period_data || next.wrote_period_data,
        dag_index_writes: combined.dag_index_writes + next.dag_index_writes,
        transaction_location_writes: combined.transaction_location_writes
            + next.transaction_location_writes,
        block_period: write_set.block_period,
        pbft_block_hash: write_set.pbft_block_hash,
        reward_votes_reset_generation: combined
            .reward_votes_reset_generation
            .max(next.reward_votes_reset_generation),
        error_code: String::new(),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum StoredRow {
    Missing,
    Matching,
    Conflicting,
}

impl StoredRow {
    /// Reads the row once so conflict and replay checks use the same value.
    pub(super) fn compare(
        storage: &Storage,
        column: Column,
        key: &[u8],
        expected: &[u8],
    ) -> Result<Self> {
        Ok(match storage.get_raw(column, key)? {
            None => Self::Missing,
            Some(bytes) if bytes == expected => Self::Matching,
            Some(_) => Self::Conflicting,
        })
    }
}

pub(super) fn unique_positioned_hash_count(writes: &[PbftFinalizationPositionedHash]) -> u64 {
    writes
        .iter()
        .map(|write| write.hash)
        .collect::<HashSet<_>>()
        .len() as u64
}
