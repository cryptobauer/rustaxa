//! Appends lambda, execution, sortition, and reward-vote rows.

use super::*;

pub(super) fn append_pbft_finalization_dynamic_lambda_storage_writes_impl(
    storage: &Storage,
    batch: &mut StorageWriteBatch,
    write_set: &PbftFinalizationStorageWriteIntent,
    rounds_count_dynamic_lambda: u32,
    dynamic_lambda: u32,
) -> Result<PbftFinalizedPeriodApplyResult> {
    if !write_set.apply_dynamic_lambda_update {
        return Ok(apply_result(
            PbftFinalizedPeriodApplyStatus::RejectedWriteSet,
            write_set,
            0,
            0,
            "PBFT_FINALIZE_DYNAMIC_LAMBDA_NOT_REQUESTED",
        ));
    }

    let mut already_applied = true;
    if write_set.persist_period_lambda {
        let period_key = write_set.block_period.to_le_bytes();
        let period_lambda = write_set.period_lambda.to_le_bytes();
        if check_existing_value(
            storage,
            Column::PeriodLambda,
            &period_key,
            &period_lambda,
            "PBFT_FINALIZE_CONFLICTING_PERIOD_LAMBDA",
        )? {
            return Ok(apply_result(
                PbftFinalizedPeriodApplyStatus::ConflictingExistingWrite,
                write_set,
                0,
                0,
                "PBFT_FINALIZE_CONFLICTING_PERIOD_LAMBDA",
            ));
        }
        already_applied &= storage
            .get_raw(Column::PeriodLambda, &period_key)?
            .is_some();
    }

    already_applied &= storage
        .get_raw(Column::RoundsCountDynamicLambda, &SINGLE_VALUE_KEY)?
        .as_deref()
        == Some(&rounds_count_dynamic_lambda.to_le_bytes());
    already_applied &= storage
        .get_raw(Column::PbftMgrRoundStep, &[PBFT_MGR_FIELD_LAMBDA])?
        .as_deref()
        == Some(&dynamic_lambda.to_le_bytes());

    if write_set.persist_period_lambda {
        storage
            .batch_put_raw(
                batch,
                Column::PeriodLambda,
                &write_set.block_period.to_le_bytes(),
                &write_set.period_lambda.to_le_bytes(),
            )
            .context("PBFT_FINALIZE_BATCH_PERIOD_LAMBDA")?;
    }
    storage
        .batch_put_raw(
            batch,
            Column::RoundsCountDynamicLambda,
            &SINGLE_VALUE_KEY,
            &rounds_count_dynamic_lambda.to_le_bytes(),
        )
        .context("PBFT_FINALIZE_BATCH_DYNAMIC_LAMBDA_ROUNDS")?;
    storage
        .batch_put_raw(
            batch,
            Column::PbftMgrRoundStep,
            &[PBFT_MGR_FIELD_LAMBDA],
            &dynamic_lambda.to_le_bytes(),
        )
        .context("PBFT_FINALIZE_BATCH_DYNAMIC_LAMBDA_FIELD")?;

    let status = if already_applied {
        PbftFinalizedPeriodApplyStatus::AlreadyAppliedSameValues
    } else {
        PbftFinalizedPeriodApplyStatus::Applied
    };
    Ok(sidecar_apply_result(status, write_set, ""))
}

pub(super) fn append_pbft_finalization_executed_status_storage_write_impl(
    storage: &Storage,
    batch: &mut StorageWriteBatch,
    write_set: &PbftFinalizationStorageWriteIntent,
) -> Result<PbftFinalizedPeriodApplyResult> {
    if !write_set.persist_executed_pbft_status {
        return Ok(apply_result(
            PbftFinalizedPeriodApplyStatus::RejectedWriteSet,
            write_set,
            0,
            0,
            "PBFT_FINALIZE_EXECUTED_STATUS_NOT_REQUESTED",
        ));
    }

    let status_key = [PBFT_MGR_STATUS_EXECUTED_BLOCK];
    let already_applied = storage
        .get_raw(Column::PbftMgrStatus, &status_key)?
        .as_deref()
        == Some(&[u8::from(write_set.executed_pbft_status)]);

    storage
        .batch_put_raw(
            batch,
            Column::PbftMgrStatus,
            &status_key,
            &[u8::from(write_set.executed_pbft_status)],
        )
        .context("PBFT_FINALIZE_BATCH_EXECUTED_STATUS")?;

    let status = if already_applied {
        PbftFinalizedPeriodApplyStatus::AlreadyAppliedSameValues
    } else {
        PbftFinalizedPeriodApplyStatus::Applied
    };
    Ok(sidecar_apply_result(status, write_set, ""))
}

pub(super) fn append_pbft_finalization_sortition_storage_write_impl(
    storage: &Storage,
    batch: &mut StorageWriteBatch,
    write_set: &PbftFinalizationStorageWriteIntent,
    stage: &PbftFinalizationStorageWriteStage,
) -> Result<PbftFinalizedPeriodApplyResult> {
    if !write_set.update_sortition_params {
        return Ok(apply_result(
            PbftFinalizedPeriodApplyStatus::RejectedWriteSet,
            write_set,
            0,
            0,
            "PBFT_FINALIZE_SORTITION_PARAMS_UPDATE_NOT_REQUESTED",
        ));
    }

    if !stage.has_sortition_params_change {
        return Ok(apply_result(
            PbftFinalizedPeriodApplyStatus::RejectedWriteSet,
            write_set,
            0,
            0,
            "PBFT_FINALIZE_MISSING_SORTITION_PARAMS_CHANGE_FACTS",
        ));
    }

    let change = SortitionParamsChange {
        period: stage.sortition_params_change_period,
        interval_efficiency: stage.sortition_params_change_interval_efficiency,
        threshold_upper: stage.sortition_params_change_threshold_upper,
    };
    let change_rlp = change.to_rlp_bytes();
    if check_existing_value(
        storage,
        Column::SortitionParamsChange,
        &change.period.to_le_bytes(),
        &change_rlp,
        "PBFT_FINALIZE_CONFLICTING_SORTITION_PARAMS_CHANGE",
    )? {
        return Ok(apply_result(
            PbftFinalizedPeriodApplyStatus::ConflictingExistingWrite,
            write_set,
            0,
            0,
            "PBFT_FINALIZE_CONFLICTING_SORTITION_PARAMS_CHANGE",
        ));
    }

    let already_applied = storage
        .get_raw(Column::SortitionParamsChange, &change.period.to_le_bytes())?
        .as_deref()
        == Some(change_rlp.as_slice());

    storage
        .batch_put_raw(
            batch,
            Column::SortitionParamsChange,
            &change.period.to_le_bytes(),
            &change_rlp,
        )
        .context("PBFT_FINALIZE_BATCH_SORTITION_CHANGE")?;

    let status = if already_applied {
        PbftFinalizedPeriodApplyStatus::AlreadyAppliedSameValues
    } else {
        PbftFinalizedPeriodApplyStatus::Applied
    };
    Ok(sidecar_apply_result(status, write_set, ""))
}

pub(super) fn append_pbft_finalization_reward_votes_reset_storage_write_impl(
    storage: &Storage,
    batch: &mut StorageWriteBatch,
    write_set: &PbftFinalizationStorageWriteIntent,
    stage: &PbftFinalizationStorageWriteStage,
) -> Result<PbftFinalizedPeriodApplyResult> {
    if !write_set.reset_reward_votes {
        return Ok(sidecar_apply_result(
            PbftFinalizedPeriodApplyStatus::RejectedWriteSet,
            write_set,
            "PBFT_FINALIZE_REWARD_VOTES_RESET_NOT_REQUESTED",
        ));
    }

    if !stage.has_reward_votes_reset {
        return Ok(sidecar_apply_result(
            PbftFinalizedPeriodApplyStatus::RejectedWriteSet,
            write_set,
            "PBFT_FINALIZE_MISSING_REWARD_VOTES_RESET_FACTS",
        ));
    }

    if stage.reward_votes_bundle_rlp.is_empty() {
        return Ok(sidecar_apply_result(
            PbftFinalizedPeriodApplyStatus::MissingRequiredPayload,
            write_set,
            "PBFT_FINALIZE_MISSING_REWARD_VOTES_BUNDLE_RLP",
        ));
    }

    let rewards_bundle = Rlp::new(stage.reward_votes_bundle_rlp.as_slice());
    if !rewards_bundle.is_list() {
        return Ok(sidecar_apply_result(
            PbftFinalizedPeriodApplyStatus::MissingRequiredPayload,
            write_set,
            "PBFT_FINALIZE_REWARD_VOTES_BUNDLE_NOT_LIST",
        ));
    }
    let rewards_count = match rewards_bundle.item_count() {
        Ok(count) => count,
        Err(_) => {
            return Ok(sidecar_apply_result(
                PbftFinalizedPeriodApplyStatus::MissingRequiredPayload,
                write_set,
                "PBFT_FINALIZE_REWARD_VOTES_BUNDLE_NOT_LIST",
            ));
        }
    };
    if rewards_count == 0 {
        return Ok(sidecar_apply_result(
            PbftFinalizedPeriodApplyStatus::MissingRequiredPayload,
            write_set,
            "PBFT_FINALIZE_REWARD_VOTES_BUNDLE_EMPTY",
        ));
    }

    let cert_voted_key = [PBFT_TWO_T_PLUS_ONE_CERT_VOTED_TYPE];
    let mut already_applied = storage
        .get_raw(Column::LatestRoundTwoTPlusOneVotes, &cert_voted_key)?
        .as_deref()
        == Some(stage.reward_votes_bundle_rlp.as_slice());
    already_applied &= storage.pbft().finalized_reward_vote_cursor()?
        == Some(StoredFinalizedRewardVoteCursor {
            period: write_set.reward_vote_period,
            round: write_set.reward_vote_round,
            step: write_set.reward_vote_step,
            block_hash: write_set.reward_vote_block_hash,
            votes_bundle_rlp: stage.reward_votes_bundle_rlp.clone(),
        });
    for vote_hash in &stage.extra_reward_vote_hashes {
        already_applied &= storage
            .get_raw(Column::ExtraRewardVotes, vote_hash.as_bytes())?
            .is_none();
    }

    storage
        .batch_delete_raw(batch, Column::LatestRoundTwoTPlusOneVotes, &cert_voted_key)
        .context("PBFT_FINALIZE_BATCH_DELETE_REWARD_VOTES_BUNDLE")?;
    storage
        .batch_put_raw(
            batch,
            Column::LatestRoundTwoTPlusOneVotes,
            &cert_voted_key,
            &stage.reward_votes_bundle_rlp,
        )
        .context("PBFT_FINALIZE_BATCH_REPLACE_REWARD_VOTES_BUNDLE")?;
    storage
        .pbft()
        .write_finalized_reward_vote_cursor_in_batch(
            batch,
            StoredFinalizedRewardVoteCursor {
                period: write_set.reward_vote_period,
                round: write_set.reward_vote_round,
                step: write_set.reward_vote_step,
                block_hash: write_set.reward_vote_block_hash,
                votes_bundle_rlp: stage.reward_votes_bundle_rlp.clone(),
            },
        )
        .context("PBFT_FINALIZE_BATCH_WRITE_REWARD_VOTE_CURSOR")?;
    for vote_hash in &stage.extra_reward_vote_hashes {
        storage
            .batch_delete_raw(batch, Column::ExtraRewardVotes, vote_hash.as_bytes())
            .context("PBFT_FINALIZE_BATCH_DELETE_EXTRA_REWARD_VOTE")?;
    }

    let status = if already_applied {
        PbftFinalizedPeriodApplyStatus::AlreadyAppliedSameValues
    } else {
        PbftFinalizedPeriodApplyStatus::Applied
    };
    Ok(sidecar_apply_result(status, write_set, ""))
}
