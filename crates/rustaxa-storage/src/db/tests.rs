use super::*;
use rustaxa_types::keccak256;
use std::fs;

fn unique_temp_dir(name: &str) -> std::path::PathBuf {
    crate::test_paths::new_path("storage-db").with_extension(name)
}

fn storage_at(name: &str) -> (std::path::PathBuf, Storage) {
    let path = unique_temp_dir(name);
    let storage = Storage::new(Config::new(path.clone())).expect("storage should initialize");
    (path, storage)
}

fn u64_le(value: u64) -> [u8; 8] {
    value.to_le_bytes()
}

fn period_lookup(period: u64) -> Vec<u8> {
    let mut stream = rlp::RlpStream::new_list(2);
    stream.append(&period);
    stream.append(&0_u64);
    stream.out().to_vec()
}

/// Encodes the canonical pre-Ficus four-field layout. The optional fifth
/// pillar-vote field is deliberately absent to cover historical pruning.
fn period_data_with_transactions(transactions: &[&[u8]]) -> Vec<u8> {
    let mut transaction_list = rlp::RlpStream::new_list(transactions.len());
    for transaction in transactions {
        transaction_list.append_raw(transaction, 1);
    }
    let mut empty_dag_bundle = rlp::RlpStream::new_list(3);
    empty_dag_bundle.begin_list(0);
    empty_dag_bundle.begin_list(0);
    empty_dag_bundle.begin_list(0);
    let mut period_data = rlp::RlpStream::new_list(4);
    period_data.append_raw(&[0xc0], 1);
    period_data.append_raw(&[0xc0], 1);
    period_data.append_raw(&empty_dag_bundle.out(), 1);
    period_data.append_raw(&transaction_list.out(), 1);
    period_data.out().to_vec()
}

#[test]
fn storage_read_snapshot_keeps_cross_column_batch() {
    let (path, storage) = storage_at("snapshot_cross_column_batch");
    let columns = [Column::Status, Column::FinalChainMeta];
    let key = b"snapshot_sequence";
    let mut batch = storage.create_write_batch();
    for column in columns {
        storage
            .batch_put_raw(&mut batch, column, key, b"old")
            .unwrap();
    }
    storage.commit_write_batch_with_sync(batch, false).unwrap();
    let old = storage.read_snapshot();
    std::thread::scope(|scope| {
        scope
            .spawn(|| {
                let mut batch = storage.create_write_batch();
                for column in columns {
                    storage
                        .batch_put_raw(&mut batch, column, key, b"new")
                        .unwrap();
                }
                storage.commit_write_batch_with_sync(batch, false).unwrap();
            })
            .join()
            .unwrap();
    });
    let fresh = storage.read_snapshot();
    for column in columns {
        assert_eq!(old.get(column, key).unwrap(), Some(b"old".to_vec()));
        assert_eq!(fresh.get(column, key).unwrap(), Some(b"new".to_vec()));
    }
    drop(fresh);
    drop(old);
    drop(storage);
    let _ = fs::remove_dir_all(path);
}

#[test]
fn storage_read_snapshot_distinguishes_missing_empty_and_error() {
    let (path, storage) = storage_at("snapshot_read_results");
    let key = crate::final_chain::EXTERNAL_EVM_PENDING_PUBLICATION_KEY;
    let missing = storage.read_snapshot();
    assert_eq!(missing.get(Column::FinalChainMeta, key).unwrap(), None);
    assert_eq!(
        missing.external_evm_pending_publication_raw().unwrap(),
        None
    );

    let mut batch = storage.create_write_batch();
    storage
        .batch_put_raw(&mut batch, Column::FinalChainMeta, key, b"")
        .unwrap();
    storage.commit_write_batch_with_sync(batch, false).unwrap();
    let empty = storage.read_snapshot();
    assert_eq!(
        empty.get(Column::FinalChainMeta, key).unwrap(),
        Some(Vec::new())
    );
    assert_eq!(
        empty.external_evm_pending_publication_raw().unwrap(),
        Some(Vec::new())
    );

    let mut batch = storage.create_write_batch();
    storage
        .batch_put_raw(&mut batch, Column::FinalChainMeta, key, b"pending")
        .unwrap();
    storage.commit_write_batch_with_sync(batch, false).unwrap();
    let present = storage.read_snapshot();
    assert_eq!(
        missing.external_evm_pending_publication_raw().unwrap(),
        None
    );
    assert_eq!(
        empty.external_evm_pending_publication_raw().unwrap(),
        Some(Vec::new())
    );
    assert_eq!(
        present.get(Column::FinalChainMeta, key).unwrap(),
        Some(b"pending".to_vec())
    );
    assert_eq!(
        present.external_evm_pending_publication_raw().unwrap(),
        Some(b"pending".to_vec())
    );

    storage
        .db
        .raw
        .drop_cf(Column::FinalChainMeta.name())
        .unwrap();
    assert!(present.get(Column::FinalChainMeta, key).is_err());
    assert!(present.external_evm_pending_publication_raw().is_err());
    drop(present);
    drop(empty);
    drop(missing);
    drop(storage);
    let _ = fs::remove_dir_all(path);
}

#[test]
fn raw_batch_commit_persists_status_value() {
    let (path, storage) = storage_at("raw_batch_commit");
    let mut batch = storage.create_write_batch();
    storage
        .batch_put_raw(&mut batch, Column::Status, &[0], &u64_le(123))
        .expect("batch put should append");
    storage
        .commit_write_batch_with_sync(batch, false)
        .expect("batch should commit");

    assert_eq!(
        storage
            .get_raw(Column::Status, &[0])
            .expect("status lookup should succeed"),
        Some(u64_le(123).to_vec())
    );
    drop(storage);
    let _ = fs::remove_dir_all(path);
}

#[test]
fn failed_reward_reset_commit_does_not_advance_generation() {
    let (path, storage) = storage_at("failed_reward_reset_generation");
    let guard = storage.lock_extra_reward_votes().unwrap();
    let batch = storage.create_write_batch();

    let result = guard.commit_reset_batch_with(batch, false, |_, _| {
        Err(anyhow::anyhow!("injected reset commit failure"))
    });

    assert!(result.is_err());
    assert_eq!(storage.extra_reward_votes_reset_generation(), 0);
    drop(guard);
    drop(storage);
    let _ = fs::remove_dir_all(path);
}

#[test]
fn dropped_raw_batch_does_not_persist_status_value() {
    let (path, storage) = storage_at("raw_batch_drop");
    let mut batch = storage.create_write_batch();
    storage
        .batch_put_raw(&mut batch, Column::Status, &[1], &u64_le(77))
        .expect("batch put should append");
    drop(batch);

    assert_eq!(
        storage
            .get_raw(Column::Status, &[1])
            .expect("status lookup should succeed"),
        None
    );
    drop(storage);
    let _ = fs::remove_dir_all(path);
}

#[test]
fn raw_batch_delete_removes_status_value() {
    let (path, storage) = storage_at("raw_batch_delete");
    storage
        .metadata()
        .write_status_field(2, 55)
        .expect("status seed should persist");

    let mut batch = storage.create_write_batch();
    storage
        .batch_delete_raw(&mut batch, Column::Status, &[2])
        .expect("batch delete should append");
    storage
        .commit_write_batch_with_sync(batch, false)
        .expect("delete batch should commit");

    assert_eq!(
        storage
            .get_raw(Column::Status, &[2])
            .expect("status lookup should succeed"),
        None
    );
    drop(storage);
    let _ = fs::remove_dir_all(path);
}

#[test]
fn light_history_prune_is_atomic_idempotent_and_survives_reopen() {
    let (path, storage) = storage_at("light_history_prune");
    let old_pbft_hash =
        hex::decode("1dcc4de8dec75d7aab85b567b6ccd41ad312451b948a7413f0a142fd40d49347").unwrap();
    let old_transaction_rlp = [0x01];
    let old_transaction_hash =
        hex::decode("5fe7f977e71dba2ea1a68e21057beebb9be2ac30c6410aa38d4f3fbe41dcffd2").unwrap();
    let retained_hash = [2_u8; 32];
    let malformed_retained_hash = [3_u8; 32];
    let mut batch = storage.create_write_batch();
    for column in [
        Column::PeriodData,
        Column::PillarBlock,
        Column::FinalChainReceiptByPeriod,
        Column::PeriodLambda,
    ] {
        let old_value = if column == Column::PeriodData {
            period_data_with_transactions(&[&old_transaction_rlp])
        } else {
            b"old".to_vec()
        };
        storage
            .batch_put_raw(&mut batch, column, &u64_le(4), &old_value)
            .unwrap();
        storage
            .batch_put_raw(&mut batch, column, &u64_le(5), b"retained")
            .unwrap();
    }
    storage
        .batch_put_raw(
            &mut batch,
            Column::FinalChainReceiptByTrxHash,
            &old_transaction_hash,
            b"old receipt",
        )
        .unwrap();
    storage
        .batch_put_raw(
            &mut batch,
            Column::FinalChainReceiptByTrxHash,
            &retained_hash,
            b"retained receipt",
        )
        .unwrap();
    storage
        .batch_put_raw(&mut batch, Column::DagBlocksLevel, &u64_le(6), b"old")
        .unwrap();
    storage
        .batch_put_raw(&mut batch, Column::DagBlocksLevel, &u64_le(7), b"retained")
        .unwrap();
    storage
        .batch_put_raw(
            &mut batch,
            Column::PbftBlockPeriod,
            &old_pbft_hash,
            &u64_le(4),
        )
        .unwrap();
    storage
        .batch_put_raw(
            &mut batch,
            Column::PbftBlockPeriod,
            &retained_hash,
            &u64_le(5),
        )
        .unwrap();
    storage
        .batch_put_raw(
            &mut batch,
            Column::TrxPeriod,
            &old_transaction_hash,
            &period_lookup(4),
        )
        .unwrap();
    for column in [Column::TrxPeriod, Column::DagBlockPeriod] {
        storage
            .batch_put_raw(&mut batch, column, &retained_hash, &period_lookup(5))
            .unwrap();
    }
    // A malformed retained reverse index proves live cleanup does not scan
    // unrelated retained rows while deriving the expired exact keys.
    storage
        .batch_put_raw(
            &mut batch,
            Column::TrxPeriod,
            &malformed_retained_hash,
            b"not rlp",
        )
        .unwrap();
    storage
        .commit_write_batch_with_sync(batch, true)
        .expect("fixture batch should commit");

    let request = LightHistoryPruneRequest {
        end_period_exclusive: 5,
        first_retained_dag_level: 7,
        non_block_periods_to_keep: 2,
        live_cleanup: true,
    };
    let first = storage
        .prune_light_history(request)
        .expect("prune should succeed");
    assert!(first.changed);
    assert!(!first.rebuilt_secondary_indexes);
    let second = storage
        .prune_light_history(request)
        .expect("retry should succeed");
    assert!(!second.changed);

    drop(storage);
    let reopened = Storage::new(Config::new(path.clone())).expect("storage should reopen");
    for column in [
        Column::PeriodData,
        Column::PillarBlock,
        Column::FinalChainReceiptByPeriod,
        Column::PeriodLambda,
    ] {
        assert_eq!(reopened.get_raw(column, &u64_le(4)).unwrap(), None);
        assert_eq!(
            reopened.get_raw(column, &u64_le(5)).unwrap(),
            Some(b"retained".to_vec())
        );
    }
    assert_eq!(
        reopened
            .get_raw(Column::DagBlocksLevel, &u64_le(6))
            .unwrap(),
        None
    );
    assert_eq!(
        reopened
            .get_raw(Column::DagBlocksLevel, &u64_le(7))
            .unwrap(),
        Some(b"retained".to_vec())
    );
    assert_eq!(
        reopened
            .get_raw(Column::PbftBlockPeriod, &old_pbft_hash)
            .unwrap(),
        None
    );
    assert_eq!(
        reopened
            .get_raw(Column::TrxPeriod, &old_transaction_hash)
            .unwrap(),
        None
    );
    assert_eq!(
        reopened
            .get_raw(Column::FinalChainReceiptByTrxHash, &old_transaction_hash)
            .unwrap(),
        None
    );
    for column in [Column::TrxPeriod, Column::DagBlockPeriod] {
        assert!(reopened.get_raw(column, &retained_hash).unwrap().is_some());
    }
    assert_eq!(
        reopened
            .get_raw(Column::TrxPeriod, &malformed_retained_hash)
            .unwrap(),
        Some(b"not rlp".to_vec())
    );
    drop(reopened);
    let _ = fs::remove_dir_all(path);
}

#[test]
fn light_history_prune_keeps_sparse_lambda_until_a_later_cutoff() -> Result<()> {
    let (path, storage) = storage_at("light_history_sparse_lambda");
    let period_data = period_data_with_transactions(&[]);
    for period in 1..=5 {
        storage.period().write(period, &period_data)?;
    }
    for (period, lambda) in [(0, 500), (1, 800), (2, 900), (5, 1_100), (8, 1_300)] {
        storage.metadata().write_period_lambda(period, lambda)?;
    }
    storage.put(Column::FinalChainReceiptByPeriod, &u64_le(5), b"receipt")?;

    let first_cut = LightHistoryPruneRequest {
        end_period_exclusive: 4,
        first_retained_dag_level: 0,
        non_block_periods_to_keep: 2,
        live_cleanup: true,
    };
    assert!(storage.prune_light_history(first_cut)?.changed);
    assert!(storage.period().data_raw(2)?.is_empty());
    assert_eq!(storage.period().data_raw(4)?, period_data);
    assert_eq!(storage.metadata().period_lambda(1, false)?, None);
    assert_eq!(storage.metadata().period_lambda(4, true)?, Some(900));
    drop(storage);

    let storage = Storage::open_existing(Config::new(path.clone()))?;
    assert!(!storage.prune_light_history(first_cut)?.changed);
    assert_eq!(storage.metadata().period_lambda(4, true)?, Some(900));

    let second_cut = LightHistoryPruneRequest {
        end_period_exclusive: 5,
        ..first_cut
    };
    assert!(storage.prune_light_history(second_cut)?.changed);
    assert!(storage.period().data_raw(4)?.is_empty());
    drop(storage);

    let storage = Storage::open_existing(Config::new(path.clone()))?;
    assert!(!storage.prune_light_history(second_cut)?.changed);
    assert_eq!(storage.period().data_raw(5)?, period_data);
    assert_eq!(
        storage.get_raw(Column::FinalChainReceiptByPeriod, &u64_le(5))?,
        Some(b"receipt".to_vec())
    );
    assert_eq!(storage.metadata().period_lambda(0, false)?, Some(500));
    assert_eq!(storage.metadata().period_lambda(2, false)?, None);
    assert_eq!(storage.metadata().period_lambda(5, false)?, Some(1_100));
    assert_eq!(storage.metadata().period_lambda(8, false)?, Some(1_300));
    drop(storage);
    fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn malformed_light_history_index_does_not_commit_partial_prune() {
    let (path, storage) = storage_at("invalid_light_history_prune");
    storage
        .put(Column::PeriodData, &u64_le(1), b"malformed period data")
        .unwrap();

    let result = storage.prune_light_history(LightHistoryPruneRequest {
        end_period_exclusive: 2,
        first_retained_dag_level: 1,
        non_block_periods_to_keep: 0,
        live_cleanup: true,
    });

    assert!(result.is_err());
    assert_eq!(
        storage.get_raw(Column::PeriodData, &u64_le(1)).unwrap(),
        Some(b"malformed period data".to_vec())
    );
    drop(storage);
    let _ = fs::remove_dir_all(path);
}

#[test]
fn offline_light_history_prune_rebuilds_receipt_index_from_retained_transactions() {
    let (path, storage) = storage_at("offline_light_history_prune");
    let old_hash = [1_u8; 32];
    let retained_hash = [2_u8; 32];
    let orphan_receipt_hash = [3_u8; 32];
    let mut batch = storage.create_write_batch();
    storage
        .batch_put_raw(&mut batch, Column::PeriodData, &u64_le(1), b"old")
        .unwrap();
    storage
        .batch_put_raw(&mut batch, Column::PeriodData, &u64_le(10), b"retained")
        .unwrap();
    storage
        .batch_put_raw(&mut batch, Column::TrxPeriod, &old_hash, &period_lookup(1))
        .unwrap();
    storage
        .batch_put_raw(
            &mut batch,
            Column::TrxPeriod,
            &retained_hash,
            &period_lookup(9),
        )
        .unwrap();
    for hash in [old_hash, retained_hash, orphan_receipt_hash] {
        storage
            .batch_put_raw(
                &mut batch,
                Column::FinalChainReceiptByTrxHash,
                &hash,
                b"receipt",
            )
            .unwrap();
    }
    storage
        .commit_write_batch_with_sync(batch, true)
        .expect("fixture batch should commit");

    let report = storage
        .prune_light_history(LightHistoryPruneRequest {
            end_period_exclusive: 10,
            first_retained_dag_level: 0,
            non_block_periods_to_keep: 2,
            live_cleanup: false,
        })
        .expect("offline prune should succeed");

    assert!(report.changed);
    assert!(report.rebuilt_secondary_indexes);
    assert_eq!(
        storage
            .get_raw(Column::FinalChainReceiptByTrxHash, &old_hash)
            .unwrap(),
        None
    );
    assert_eq!(
        storage
            .get_raw(Column::FinalChainReceiptByTrxHash, &orphan_receipt_hash)
            .unwrap(),
        None
    );
    assert!(
        storage
            .get_raw(Column::FinalChainReceiptByTrxHash, &retained_hash)
            .unwrap()
            .is_some()
    );
    assert!(
        !storage
            .prune_light_history(LightHistoryPruneRequest {
                end_period_exclusive: 10,
                first_retained_dag_level: 0,
                non_block_periods_to_keep: 2,
                live_cleanup: false,
            })
            .unwrap()
            .changed
    );
    drop(storage);
    let _ = fs::remove_dir_all(path);
}

mod database_options_and_integrity;
