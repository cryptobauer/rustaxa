//! Checks primary finalized period writes and conflict handling.

use super::*;

#[test]
fn append_primary_storage_writes_head_period_data_and_indexes() {
    let temp_dir = unique_temp_dir("rustaxa_consensus_pbft_finalize_primary_stage");
    {
        let storage =
            Storage::new(Config::new(temp_dir.clone())).expect("storage should initialize");
        let write_set = storage_write_intent();
        let mut batch = storage.create_write_batch();

        let result = append_pbft_finalized_period_storage_writes(&storage, &mut batch, &write_set)
            .expect("primary stage append should succeed");

        assert_eq!(result.status, PbftFinalizedPeriodApplyStatus::Applied);
        assert!(result.wrote_pbft_head);
        assert!(result.wrote_period_data);
        assert_eq!(
            result.dag_index_writes,
            write_set.dag_block_period_writes.len()
        );

        storage
            .commit_write_batch_with_sync(batch, false)
            .expect("primary writes should commit");

        assert_eq!(
            storage
                .get_raw(Column::PbftHead, write_set.pbft_head_hash.as_bytes())
                .expect("should query pbft head"),
            Some(write_set.pbft_head_payload.clone())
        );
        assert_eq!(
            storage
                .get_raw(
                    Column::PbftBlockPeriod,
                    write_set.pbft_block_hash.as_bytes()
                )
                .expect("should query pbft block period"),
            Some(write_set.block_period.to_le_bytes().to_vec())
        );
        assert_eq!(
            storage
                .get_raw(Column::PeriodData, &write_set.block_period.to_le_bytes())
                .expect("should query period data"),
            Some(write_set.period_data_rlp.clone())
        );
        assert_eq!(
            storage
                .get_raw(Column::DagBlockPeriod, hash(1).as_bytes())
                .expect("should query dag period index"),
            Some(block_position_rlp(write_set.block_period, 0))
        );
        assert_eq!(
            storage
                .get_raw(Column::DagBlockPeriod, hash(2).as_bytes())
                .expect("should query dag period index"),
            Some(block_position_rlp(write_set.block_period, 1))
        );
        assert_eq!(
            storage
                .get_raw(Column::TrxPeriod, hash(3).as_bytes())
                .expect("should query tx index"),
            Some(block_position_rlp(write_set.block_period, 0))
        );
    }

    let _ = std::fs::remove_dir_all(temp_dir);
}

#[test]
fn append_primary_storage_is_idempotent_when_rows_already_match() {
    let temp_dir = unique_temp_dir("rustaxa_consensus_pbft_finalize_primary_idempotent");
    {
        let storage =
            Storage::new(Config::new(temp_dir.clone())).expect("storage should initialize");
        let write_set = storage_write_intent();
        let mut batch = storage.create_write_batch();
        append_pbft_finalized_period_storage_writes(&storage, &mut batch, &write_set)
            .expect("initial primary stage should apply");
        storage
            .commit_write_batch_with_sync(batch, false)
            .expect("initial commit should succeed");

        let mut batch = storage.create_write_batch();
        let result = append_pbft_finalized_period_storage_writes(&storage, &mut batch, &write_set)
            .expect("second apply should be idempotent");
        assert_eq!(
            result.status,
            PbftFinalizedPeriodApplyStatus::AlreadyAppliedSameValues
        );
        storage
            .commit_write_batch_with_sync(batch, false)
            .expect("idempotent commit should succeed");
    }

    let _ = std::fs::remove_dir_all(temp_dir);
}

#[test]
fn append_primary_storage_commits_prepared_pillar_row_and_rejects_conflicts() {
    let temp_dir = unique_temp_dir("rustaxa_consensus_pbft_finalize_pillar_atomic");
    {
        let storage =
            Storage::new(Config::new(temp_dir.clone())).expect("storage should initialize");
        let write_set = storage_write_intent();
        let pillar_period = 42_u64;
        let pillar_rlp = canonical_pillar_block(pillar_period);
        let stage = PbftFinalizationStorageWriteStage {
            has_prepared_pillar_block: true,
            prepared_pillar_block_period: pillar_period,
            prepared_pillar_block_rlp: pillar_rlp.clone(),
            ..Default::default()
        };

        let mut batch = storage.create_write_batch();
        let result =
            append_pbft_finalization_storage_write(&storage, &mut batch, &write_set, stage.clone())
                .expect("primary stage with pillar row should append");
        assert_eq!(result.status, PbftFinalizedPeriodApplyStatus::Applied);
        storage
            .commit_write_batch_with_sync(batch, false)
            .expect("PBFT and pillar rows should commit atomically");
        assert_eq!(
            storage
                .get_raw(Column::PillarBlock, &pillar_period.to_le_bytes())
                .expect("pillar row should load"),
            Some(pillar_rlp.clone())
        );

        let mut retry_batch = storage.create_write_batch();
        let retry = append_pbft_finalization_storage_write(
            &storage,
            &mut retry_batch,
            &write_set,
            stage.clone(),
        )
        .expect("matching retry should be classified");
        assert_eq!(
            retry.status,
            PbftFinalizedPeriodApplyStatus::AlreadyAppliedSameValues
        );

        let mut conflict_batch = storage.create_write_batch();
        let conflicting_pillar_rlp = rustaxa_types::pillar::PillarBlock {
            period: pillar_period,
            state_root: H256::from_low_u64_be(0xfeed),
            previous_pillar_block_hash: H256::from_low_u64_be(pillar_period.saturating_sub(1)),
            bridge_root: H256::from_low_u64_be(pillar_period.saturating_add(2)),
            epoch: pillar_period.into(),
            validator_vote_count_changes: Vec::new(),
        }
        .encode_rlp();
        let conflict = append_pbft_finalization_storage_write(
            &storage,
            &mut conflict_batch,
            &write_set,
            PbftFinalizationStorageWriteStage {
                prepared_pillar_block_rlp: conflicting_pillar_rlp,
                ..stage
            },
        )
        .expect("conflicting retry should be classified");
        assert_eq!(
            conflict.status,
            PbftFinalizedPeriodApplyStatus::ConflictingExistingWrite
        );
        assert_eq!(
            conflict.error_code,
            "PBFT_FINALIZE_CONFLICTING_PILLAR_BLOCK"
        );
    }

    let _ = std::fs::remove_dir_all(temp_dir);
}

#[test]
fn append_primary_storage_rejects_malformed_prepared_pillar_block_rlp() {
    let temp_dir = unique_temp_dir("rustaxa_consensus_pbft_finalize_pillar_malformed");
    {
        let storage =
            Storage::new(Config::new(temp_dir.clone())).expect("storage should initialize");
        let write_set = storage_write_intent();
        let mut batch = storage.create_write_batch();
        let result = append_pbft_finalization_storage_write(
            &storage,
            &mut batch,
            &write_set,
            PbftFinalizationStorageWriteStage {
                has_prepared_pillar_block: true,
                prepared_pillar_block_period: 42,
                prepared_pillar_block_rlp: vec![0xc1, 0x03],
                ..Default::default()
            },
        )
        .expect("malformed prepared pillar block should be classified");
        assert_eq!(
            result.status,
            PbftFinalizedPeriodApplyStatus::RejectedWriteSet
        );
        assert_eq!(
            result.error_code,
            "PBFT_FINALIZE_MALFORMED_PREPARED_PILLAR_BLOCK"
        );
    }
    let _ = std::fs::remove_dir_all(temp_dir);
}

#[test]
fn append_primary_storage_rejects_prepared_pillar_block_period_mismatch() {
    let temp_dir = unique_temp_dir("rustaxa_consensus_pbft_finalize_pillar_period_mismatch");
    {
        let storage =
            Storage::new(Config::new(temp_dir.clone())).expect("storage should initialize");
        let write_set = storage_write_intent();
        let mut batch = storage.create_write_batch();
        let decoded = rustaxa_types::pillar::PillarBlock {
            period: 41,
            state_root: H256::from_low_u64_be(5),
            previous_pillar_block_hash: H256::from_low_u64_be(4),
            bridge_root: H256::from_low_u64_be(6),
            epoch: 7.into(),
            validator_vote_count_changes: Vec::new(),
        }
        .encode_rlp();
        let result = append_pbft_finalization_storage_write(
            &storage,
            &mut batch,
            &write_set,
            PbftFinalizationStorageWriteStage {
                has_prepared_pillar_block: true,
                prepared_pillar_block_period: 42,
                prepared_pillar_block_rlp: decoded.clone(),
                ..Default::default()
            },
        )
        .expect("prepared pillar block period mismatch should be rejected");
        assert_eq!(
            result.status,
            PbftFinalizedPeriodApplyStatus::RejectedWriteSet
        );
        assert_eq!(
            result.error_code,
            "PBFT_FINALIZE_PREPARED_PILLAR_BLOCK_PERIOD_MISMATCH"
        );
    }
    let _ = std::fs::remove_dir_all(temp_dir);
}

#[test]
fn append_stage_rejects_unknown_stage() {
    let temp_dir = unique_temp_dir("rustaxa_consensus_pbft_finalize_unknown_stage");
    {
        let storage =
            Storage::new(Config::new(temp_dir.clone())).expect("storage should initialize");
        let write_set = storage_write_intent();
        let mut batch = storage.create_write_batch();

        let result = append_pbft_finalization_storage_write(
            &storage,
            &mut batch,
            &write_set,
            PbftFinalizationStorageWriteStage {
                stage: 255,
                ..Default::default()
            },
        )
        .expect("unknown stage should map to rejection status");

        assert_eq!(
            result.status,
            PbftFinalizedPeriodApplyStatus::RejectedWriteSet
        );
        assert_eq!(
            result.error_code,
            "PBFT_FINALIZE_UNKNOWN_STORAGE_WRITE_STAGE"
        );
    }

    let _ = std::fs::remove_dir_all(temp_dir);
}

#[test]
fn apply_storage_writes_does_not_commit_on_stage_reject() {
    let temp_dir = unique_temp_dir("rustaxa_consensus_pbft_finalize_apply_rollback");
    {
        let storage =
            Storage::new(Config::new(temp_dir.clone())).expect("storage should initialize");
        let write_set = storage_write_intent();

        let result = apply_pbft_finalization_storage_writes(
            &storage,
            &write_set,
            vec![
                PbftFinalizationStorageWriteStage {
                    stage: APPEND_STAGE_PRIMARY_FINALIZATION,
                    ..Default::default()
                },
                PbftFinalizationStorageWriteStage {
                    stage: APPEND_STAGE_EXECUTED_STATUS,
                    ..Default::default()
                },
            ],
            false,
        )
        .expect("apply should return rejection path without transport error");

        assert_eq!(
            result.status,
            PbftFinalizedPeriodApplyStatus::RejectedWriteSet
        );
        assert_eq!(
            storage
                .get_raw(Column::PbftHead, write_set.pbft_head_hash.as_bytes())
                .expect("query should succeed"),
            None
        );
        assert_eq!(
            storage
                .get_raw(
                    Column::PbftBlockPeriod,
                    write_set.pbft_block_hash.as_bytes()
                )
                .expect("query should succeed"),
            None
        );
    }

    let _ = std::fs::remove_dir_all(temp_dir);
}
