//! Appends the primary finalized period and its indexes to a batch.

use super::*;

pub(super) fn append_pbft_finalized_period_storage_writes_impl(
    storage: &Storage,
    batch: &mut StorageWriteBatch,
    write_set: &PbftFinalizationStorageWriteIntent,
    stage: &PbftFinalizationStorageWriteStage,
) -> Result<PbftFinalizedPeriodApplyResult> {
    if !write_set.persist_pbft_head && !write_set.persist_period_data {
        return Ok(apply_result(
            PbftFinalizedPeriodApplyStatus::RejectedWriteSet,
            write_set,
            0,
            0,
            "PBFT_FINALIZE_REJECTED_WRITE_SET",
        ));
    }

    if write_set.persist_pbft_head && write_set.pbft_head_payload.is_empty() {
        return Ok(apply_result(
            PbftFinalizedPeriodApplyStatus::MissingRequiredPayload,
            write_set,
            0,
            0,
            "PBFT_FINALIZE_MISSING_PBFT_HEAD_PAYLOAD",
        ));
    }

    if write_set.persist_period_data && write_set.period_data_rlp.is_empty() {
        return Ok(apply_result(
            PbftFinalizedPeriodApplyStatus::MissingRequiredPayload,
            write_set,
            0,
            0,
            "PBFT_FINALIZE_MISSING_PERIOD_DATA_RLP",
        ));
    }

    let mut already_applied = true;
    let mut pending_deletes_absent = true;
    let pbft_block_hash = write_set.pbft_block_hash;
    let pbft_head_hash = write_set.pbft_head_hash;

    if write_set.persist_pbft_head {
        already_applied &= storage
            .get_raw(Column::PbftHead, pbft_head_hash.as_bytes())?
            .as_deref()
            == Some(write_set.pbft_head_payload.as_slice());
    }

    if write_set.persist_period_data {
        let period_key = write_set.block_period.to_le_bytes();
        let period_value = write_set.block_period.to_le_bytes();
        if check_existing_value(
            storage,
            Column::PbftBlockPeriod,
            pbft_block_hash.as_bytes(),
            &period_value,
            "PBFT_FINALIZE_CONFLICTING_PBFT_PERIOD",
        )? {
            return Ok(apply_result(
                PbftFinalizedPeriodApplyStatus::ConflictingExistingWrite,
                write_set,
                0,
                0,
                "PBFT_FINALIZE_CONFLICTING_PBFT_PERIOD",
            ));
        }
        already_applied &= storage
            .get_raw(Column::PbftBlockPeriod, pbft_block_hash.as_bytes())?
            .is_some();

        if check_existing_value(
            storage,
            Column::PeriodData,
            &period_key,
            &write_set.period_data_rlp,
            "PBFT_FINALIZE_CONFLICTING_PERIOD_DATA",
        )? {
            return Ok(apply_result(
                PbftFinalizedPeriodApplyStatus::ConflictingExistingWrite,
                write_set,
                0,
                0,
                "PBFT_FINALIZE_CONFLICTING_PERIOD_DATA",
            ));
        }
        already_applied &= storage.get_raw(Column::PeriodData, &period_key)?.is_some();

        for write in &write_set.dag_block_period_writes {
            let hash = write.hash;
            let value = block_position_rlp(write_set.block_period, write.position);
            if check_existing_value(
                storage,
                Column::DagBlockPeriod,
                hash.as_bytes(),
                &value,
                "PBFT_FINALIZE_CONFLICTING_DAG_PERIOD",
            )? {
                return Ok(apply_result(
                    PbftFinalizedPeriodApplyStatus::ConflictingExistingWrite,
                    write_set,
                    0,
                    0,
                    "PBFT_FINALIZE_CONFLICTING_DAG_PERIOD",
                ));
            }
            already_applied &= storage
                .get_raw(Column::DagBlockPeriod, hash.as_bytes())?
                .is_some();
            pending_deletes_absent &= storage
                .get_raw(Column::DagBlocks, hash.as_bytes())?
                .is_none();
        }

        for write in &write_set.transaction_location_writes {
            let hash = write.hash;
            let value = block_position_rlp(write_set.block_period, write.position);
            if check_existing_value(
                storage,
                Column::TrxPeriod,
                hash.as_bytes(),
                &value,
                "PBFT_FINALIZE_CONFLICTING_TRANSACTION_LOCATION",
            )? {
                return Ok(apply_result(
                    PbftFinalizedPeriodApplyStatus::ConflictingExistingWrite,
                    write_set,
                    0,
                    0,
                    "PBFT_FINALIZE_CONFLICTING_TRANSACTION_LOCATION",
                ));
            }
            already_applied &= storage
                .get_raw(Column::TrxPeriod, hash.as_bytes())?
                .is_some();
            pending_deletes_absent &= storage
                .get_raw(Column::Transactions, hash.as_bytes())?
                .is_none();
        }

        if stage.has_prepared_pillar_block {
            if stage.prepared_pillar_block_rlp.is_empty() {
                return Ok(apply_result(
                    PbftFinalizedPeriodApplyStatus::MissingRequiredPayload,
                    write_set,
                    0,
                    0,
                    "PBFT_FINALIZE_MISSING_PREPARED_PILLAR_BLOCK_RLP",
                ));
            }

            let prepared_pillar_block =
                match PillarBlock::decode_rlp(&stage.prepared_pillar_block_rlp) {
                    Ok(block) => block,
                    Err(_) => {
                        return Ok(apply_result(
                            PbftFinalizedPeriodApplyStatus::RejectedWriteSet,
                            write_set,
                            0,
                            0,
                            "PBFT_FINALIZE_MALFORMED_PREPARED_PILLAR_BLOCK",
                        ));
                    }
                };
            if prepared_pillar_block.encode_rlp() != stage.prepared_pillar_block_rlp {
                return Ok(apply_result(
                    PbftFinalizedPeriodApplyStatus::RejectedWriteSet,
                    write_set,
                    0,
                    0,
                    "PBFT_FINALIZE_NON_CANONICAL_PREPARED_PILLAR_BLOCK",
                ));
            }
            if prepared_pillar_block.period != stage.prepared_pillar_block_period {
                return Ok(apply_result(
                    PbftFinalizedPeriodApplyStatus::RejectedWriteSet,
                    write_set,
                    0,
                    0,
                    "PBFT_FINALIZE_PREPARED_PILLAR_BLOCK_PERIOD_MISMATCH",
                ));
            }

            let pillar_block_key = stage.prepared_pillar_block_period.to_le_bytes();
            if check_existing_value(
                storage,
                Column::PillarBlock,
                &pillar_block_key,
                &stage.prepared_pillar_block_rlp,
                "PBFT_FINALIZE_CONFLICTING_PILLAR_BLOCK",
            )? {
                return Ok(apply_result(
                    PbftFinalizedPeriodApplyStatus::ConflictingExistingWrite,
                    write_set,
                    0,
                    0,
                    "PBFT_FINALIZE_CONFLICTING_PILLAR_BLOCK",
                ));
            }

            already_applied &= storage
                .get_raw(Column::PillarBlock, &pillar_block_key)?
                .is_some();
        }
    }

    if write_set.persist_pbft_head {
        storage
            .batch_put_raw(
                batch,
                Column::PbftHead,
                pbft_head_hash.as_bytes(),
                &write_set.pbft_head_payload,
            )
            .context("PBFT_FINALIZE_BATCH_PBFT_HEAD")?;
    }

    if write_set.persist_period_data {
        storage
            .batch_put_raw(
                batch,
                Column::PbftBlockPeriod,
                pbft_block_hash.as_bytes(),
                &write_set.block_period.to_le_bytes(),
            )
            .context("PBFT_FINALIZE_BATCH_PBFT_PERIOD")?;
        storage
            .batch_put_raw(
                batch,
                Column::PeriodData,
                &write_set.block_period.to_le_bytes(),
                &write_set.period_data_rlp,
            )
            .context("PBFT_FINALIZE_BATCH_PERIOD_DATA")?;

        for write in &write_set.dag_block_period_writes {
            let hash = write.hash;
            storage
                .batch_delete_raw(batch, Column::DagBlocks, hash.as_bytes())
                .context("PBFT_FINALIZE_BATCH_DELETE_PENDING_DAG")?;
            storage
                .batch_put_raw(
                    batch,
                    Column::DagBlockPeriod,
                    hash.as_bytes(),
                    &block_position_rlp(write_set.block_period, write.position),
                )
                .context("PBFT_FINALIZE_BATCH_DAG_PERIOD")?;
        }

        for write in &write_set.transaction_location_writes {
            let hash = write.hash;
            storage
                .batch_delete_raw(batch, Column::Transactions, hash.as_bytes())
                .context("PBFT_FINALIZE_BATCH_DELETE_PENDING_TRANSACTION")?;
            storage
                .batch_put_raw(
                    batch,
                    Column::TrxPeriod,
                    hash.as_bytes(),
                    &block_position_rlp(write_set.block_period, write.position),
                )
                .context("PBFT_FINALIZE_BATCH_TRANSACTION_LOCATION")?;
        }

        if stage.has_prepared_pillar_block {
            let pillar_block_key = stage.prepared_pillar_block_period.to_le_bytes();
            storage
                .batch_put_raw(
                    batch,
                    Column::PillarBlock,
                    &pillar_block_key,
                    &stage.prepared_pillar_block_rlp,
                )
                .context("PBFT_FINALIZE_BATCH_PREPARED_PILLAR_BLOCK")?;
        }
    }

    let status = if already_applied && pending_deletes_absent {
        PbftFinalizedPeriodApplyStatus::AlreadyAppliedSameValues
    } else {
        PbftFinalizedPeriodApplyStatus::Applied
    };

    Ok(apply_result(
        status,
        write_set,
        write_set.dag_block_period_writes.len(),
        write_set.transaction_location_writes.len(),
        "",
    ))
}

pub(super) fn block_position_rlp(period: u64, position: u32) -> Vec<u8> {
    let mut stream = RlpStream::new_list(2);
    stream.append(&period);
    stream.append(&position);
    stream.out().to_vec()
}
