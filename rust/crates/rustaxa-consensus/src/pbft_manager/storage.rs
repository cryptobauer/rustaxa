//! Applies manager lifecycle updates to native storage.

use super::*;

pub(crate) fn check_owner_period_reset_storage(
    storage: &Storage,
    reset: &PbftManagerTransitionPlan,
) -> Result<()> {
    let pbft = storage.pbft();
    anyhow::ensure!(
        (!reset.persist_round
            || pbft.manager_field(PBFT_MGR_FIELD_ROUND)?.map(u64::from) == Some(reset.new_round))
            && (!reset.persist_step
                || pbft.manager_field(PBFT_MGR_FIELD_STEP)?.map(u64::from) == Some(reset.new_step))
            && (!reset.reset_next_voted_statuses
                || (pbft.manager_status(PBFT_MGR_STATUS_NEXT_VOTED_SOFT_VALUE)? == Some(false)
                    && pbft.manager_status(PBFT_MGR_STATUS_NEXT_VOTED_NULL_BLOCK_HASH)?
                        == Some(false)))
            && pbft.manager_status(PBFT_MGR_STATUS_EXECUTED_BLOCK)? == Some(false),
        "PRODUCTION_PERIOD_RESET_STORAGE_MISMATCH"
    );
    Ok(())
}

/// Persists one PBFT manager cursor field through Rust-owned storage.
///
/// Inputs:
/// - `storage`: shared Rust storage handle owned by the PBFT manager runtime.
/// - `field`: stable PBFT manager field id for round or step.
/// - `value`: absolute cursor value to persist.
///
/// Outputs:
/// - Writes the field to `pbft_mgr_round_step` and returns success after the
///   durable write completes.
///
/// Invariants and edge behavior:
/// - This is intentionally not a generic manager-field bridge. Dynamic lambda
///   is written by the finalization/dynamic-lambda storage paths that own that
///   state transition.
/// - Unsupported fields return an error without writing storage.
pub fn apply_pbft_manager_cursor_field_storage(
    storage: &Storage,
    field: u8,
    value: u32,
) -> Result<()> {
    match field {
        PBFT_MGR_FIELD_ROUND | PBFT_MGR_FIELD_STEP => {
            storage.pbft().write_manager_field(field, value)
        }
        _ => Err(anyhow!(
            "unsupported PBFT manager cursor field for runtime storage write: {field}"
        )),
    }
}

/// Persists the PBFT manager's latest cert-voted block through Rust storage.
///
/// Inputs:
/// - `storage`: shared Rust storage handle owned by the PBFT manager runtime.
/// - `round`: PBFT round that produced the cert vote.
/// - `block_rlp`: canonical signed PBFT block RLP payload.
///
/// Outputs:
/// - Stores the legacy `[round, block_rlp]` row in
///   `cert_voted_block_in_round` and returns after the write completes.
///
/// Invariants and edge behavior:
/// - Empty block payloads are rejected before storage writes because restart
///   recovery cannot materialize a PBFT block from an empty sidecar.
/// - The row is overwritten on each successful cert vote, matching legacy
///   RocksDB put semantics.
pub fn save_cert_voted_block_in_round_storage(
    storage: &Storage,
    round: u64,
    block_rlp: &[u8],
) -> Result<()> {
    if block_rlp.is_empty() {
        return Err(anyhow!("PBFT_MANAGER_CERT_VOTED_BLOCK_EMPTY_PAYLOAD"));
    }
    storage
        .pbft()
        .write_cert_voted_block_in_round(round, block_rlp)
}

/// Persists the delayed executed-block manager-status reset.
///
/// Inputs:
/// - `storage`: native Rust storage handle.
///
/// Outputs:
/// - Writes `PbftMgrStatus::ExecutedBlock = false` through `rustaxa-storage`.
///
/// Invariants and edge behavior:
/// - This owns only the durable status row. Callers must update live/runtime
///   mirrors only after this function returns success.
/// - The native PBFT application runtime preserves the required
///   post-finalization ordering before applying this reset.
pub fn apply_executed_block_reset_storage(storage: &Storage) -> Result<()> {
    storage
        .pbft()
        .write_manager_status(PBFT_MGR_STATUS_EXECUTED_BLOCK, false)
        .context("PBFT_MANAGER_EXECUTED_BLOCK_RESET_WRITE")
}

/// Persists a successful next-vote manager status through Rust storage.
///
/// Inputs:
/// - `storage`: native Rust storage handle.
/// - `status`: PBFT manager status field. Only `NextVotedSoftValue` and
///   `NextVotedNullBlockHash` are accepted.
///
/// Outputs:
/// - Writes the accepted status row as `true`.
///
/// Invariants and edge behavior:
/// - This helper owns only the durable status row. Vote generation, vote
///   gossip, and live C++ mirror flags remain executor-side boundaries until
///   the state-action executor moves to Rust.
/// - Any status outside the next-voted family is rejected so this cannot become
///   a generic PBFT manager status bridge.
pub fn apply_next_voted_status_storage(storage: &Storage, status: u8) -> Result<()> {
    match status {
        PBFT_MGR_STATUS_NEXT_VOTED_SOFT_VALUE | PBFT_MGR_STATUS_NEXT_VOTED_NULL_BLOCK_HASH => {
            storage
                .pbft()
                .write_manager_status(status, true)
                .context("PBFT_MANAGER_NEXT_VOTED_STATUS_WRITE")
        }
        _ => Err(anyhow!("PBFT_MANAGER_NEXT_VOTED_STATUS_UNSUPPORTED")),
    }
}

fn transition_storage_applied(applied_writes: u64) -> PbftManagerTransitionStorageResult {
    PbftManagerTransitionStorageResult {
        status: PbftManagerTransitionStorageStatus::Applied,
        applied_writes,
        error_code: String::new(),
    }
}

fn transition_storage_rejected(error_code: &str) -> PbftManagerTransitionStorageResult {
    PbftManagerTransitionStorageResult {
        status: PbftManagerTransitionStorageStatus::Rejected,
        applied_writes: 0,
        error_code: error_code.to_string(),
    }
}

fn to_manager_u32(
    value: u64,
    error_code: &str,
) -> std::result::Result<u32, PbftManagerTransitionStorageResult> {
    u32::try_from(value).map_err(|_| transition_storage_rejected(error_code))
}

pub(crate) fn append_transition_storage_to_batch(
    storage: &Storage,
    batch: &mut StorageWriteBatch,
    plan: &PbftManagerTransitionPlan,
) -> std::result::Result<u64, PbftManagerTransitionStorageResult> {
    let mut applied_writes = 0;
    let pbft = storage.pbft();

    if plan.persist_round {
        let round = to_manager_u32(
            plan.new_round,
            "PBFT_MANAGER_TRANSITION_STORAGE_ROUND_OVERFLOW",
        )?;
        if pbft
            .write_manager_field_in_batch(batch, PBFT_MGR_FIELD_ROUND, round)
            .is_err()
        {
            return Err(transition_storage_rejected(
                "PBFT_MANAGER_TRANSITION_STORAGE_WRITE_FAILURE",
            ));
        }
        applied_writes += 1;
    }

    if plan.persist_step {
        let step = to_manager_u32(
            plan.new_step,
            "PBFT_MANAGER_TRANSITION_STORAGE_STEP_OVERFLOW",
        )?;
        if pbft
            .write_manager_field_in_batch(batch, PBFT_MGR_FIELD_STEP, step)
            .is_err()
        {
            return Err(transition_storage_rejected(
                "PBFT_MANAGER_TRANSITION_STORAGE_WRITE_FAILURE",
            ));
        }
        applied_writes += 1;
    }

    if plan.reset_next_voted_statuses {
        if pbft
            .write_manager_status_in_batch(batch, PBFT_MGR_STATUS_NEXT_VOTED_NULL_BLOCK_HASH, false)
            .and_then(|_| {
                pbft.write_manager_status_in_batch(
                    batch,
                    PBFT_MGR_STATUS_NEXT_VOTED_SOFT_VALUE,
                    false,
                )
            })
            .is_err()
        {
            return Err(transition_storage_rejected(
                "PBFT_MANAGER_TRANSITION_STORAGE_WRITE_FAILURE",
            ));
        }
        applied_writes += 2;
    }

    if plan.remove_cert_voted_block {
        if pbft
            .remove_cert_voted_block_in_round_in_batch(batch)
            .is_err()
        {
            return Err(transition_storage_rejected(
                "PBFT_MANAGER_TRANSITION_STORAGE_WRITE_FAILURE",
            ));
        }
        applied_writes += 1;
    }

    Ok(applied_writes)
}

/// Applies PBFT manager transition persistence in one Rust-owned storage batch.
///
/// Inputs:
/// - `storage`: native Rust storage handle.
/// - `plan`: accepted transition plan from Rust PBFT manager planning/runtime.
/// - `own_vote_hashes`: latest-round own-vote keys to delete when
///   `plan.clear_own_votes` is set.
/// - `sync`: RocksDB write-sync setting for the committed batch.
///
/// Outputs:
/// - A storage result with stable status, applied write count, and rejection
///   code.
///
/// Invariants and edge behavior:
/// - This owns the full durable commit for manager cursor/status transitions
///   and latest-round own-vote cleanup.
/// - Callers must advance Rust runtime state and C++ mirrors only after an
///   `Applied` result.
/// - Executed-block reset remains outside this batch so the native application
///   runtime can preserve post-finalization ordering.
pub fn apply_pbft_manager_transition_storage(
    storage: &Storage,
    plan: &PbftManagerTransitionPlan,
    own_vote_hashes: &[H256],
    sync: bool,
) -> Result<PbftManagerTransitionStorageResult> {
    if plan.status != PbftManagerTransitionStatus::Ready {
        return Ok(transition_storage_rejected(
            "PBFT_MANAGER_TRANSITION_STORAGE_PLAN_NOT_READY",
        ));
    }
    if !plan.clear_own_votes && !own_vote_hashes.is_empty() {
        return Ok(transition_storage_rejected(
            "PBFT_MANAGER_TRANSITION_STORAGE_UNEXPECTED_OWN_VOTE_HASHES",
        ));
    }

    let mut batch = storage.create_write_batch();
    let mut applied_writes = match append_transition_storage_to_batch(storage, &mut batch, plan) {
        Ok(applied_writes) => applied_writes,
        Err(result) => return Ok(result),
    };

    if plan.clear_own_votes {
        for hash in own_vote_hashes {
            if storage
                .pbft()
                .remove_own_verified_vote_in_batch(&mut batch, *hash)
                .is_err()
            {
                return Ok(transition_storage_rejected(
                    "PBFT_MANAGER_TRANSITION_STORAGE_WRITE_FAILURE",
                ));
            }
        }
        applied_writes += own_vote_hashes.len() as u64;
    }

    if storage.commit_write_batch_with_sync(batch, sync).is_err() {
        return Ok(transition_storage_rejected(
            "PBFT_MANAGER_TRANSITION_STORAGE_COMMIT_FAILURE",
        ));
    }

    Ok(transition_storage_applied(applied_writes))
}
