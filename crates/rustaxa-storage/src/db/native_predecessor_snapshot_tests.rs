//! Tests for pinned reads of native predecessor rows.

use super::*;

fn config() -> Config {
    let path = crate::test_paths::new_path("native_snapshot");
    let mut config = Config::new(path);
    config.db_write_buffer_size = 2 * 1024 * 1024;
    config.max_total_wal_size = 32 * 1024 * 1024;
    config.max_open_files = 32;
    config
}

#[test]
fn pbft_execution_schedule_storage_preserves_namespace_snapshots_and_reopen() {
    type ColumnRows = std::collections::BTreeMap<String, Vec<(Vec<u8>, Vec<u8>)>>;

    fn contents(storage: &Storage, columns: &[Column]) -> ColumnRows {
        columns
            .iter()
            .map(|column| {
                let rows = storage
                    .iter(*column)
                    .map(|row| {
                        let (key, value) = row.unwrap();
                        (key.into_vec(), value.into_vec())
                    })
                    .collect();
                (column.name().to_string(), rows)
            })
            .collect()
    }
    let config = config();
    let columns = config.column_families.clone();
    let storage = Storage::new(config.clone()).unwrap();
    let mut batch = storage.create_write_batch();
    for field in 0..=u8::MAX {
        storage
            .metadata()
            .write_status_field_in_batch(&mut batch, field, u64::from(field))
            .unwrap();
    }
    storage.commit_write_batch_with_sync(batch, true).unwrap();
    let original = contents(&storage, &columns);
    assert_eq!(
        storage.metadata().pbft_execution_schedule_raw().unwrap(),
        None
    );
    let mut dropped = storage.create_write_batch();
    storage
        .metadata()
        .write_pbft_execution_schedule_in_batch(&mut dropped, &[0xc0])
        .unwrap();
    drop(dropped);
    assert_eq!(contents(&storage, &columns), original);
    let missing = storage.read_snapshot();
    let mut batch = storage.create_write_batch();
    storage
        .metadata()
        .write_pbft_execution_schedule_in_batch(&mut batch, &[])
        .unwrap();
    storage.commit_write_batch_with_sync(batch, false).unwrap();
    let empty = storage.read_snapshot();
    let record = vec![0xc1, 1];
    let mut batch = storage.create_write_batch();
    storage
        .metadata()
        .write_pbft_execution_schedule_in_batch(&mut batch, &record)
        .unwrap();
    storage.commit_write_batch_with_sync(batch, false).unwrap();
    assert_eq!(missing.pbft_execution_schedule_raw().unwrap(), None);
    assert_eq!(empty.pbft_execution_schedule_raw().unwrap(), Some(vec![]));
    assert_eq!(
        storage
            .read_snapshot()
            .pbft_execution_schedule_raw()
            .unwrap(),
        Some(record.clone())
    );
    let mut expected = original;
    let status = expected.get_mut(Column::Status.name()).unwrap();
    status.push((
        crate::metadata::PBFT_EXECUTION_SCHEDULE_KEY.to_vec(),
        record.clone(),
    ));
    status.sort();
    assert_eq!(contents(&storage, &columns), expected);
    drop(empty);
    drop(missing);
    drop(storage);
    let reopened = Storage::open_existing(config).unwrap();
    assert_eq!(
        reopened.metadata().pbft_execution_schedule_raw().unwrap(),
        Some(record)
    );
    assert_eq!(contents(&reopened, &columns), expected);
}

#[test]
fn pbft_execution_schedule_snapshot_propagates_missing_column() {
    let mut config = config();
    config
        .column_families
        .retain(|column| *column != Column::Status);
    let storage = Storage::new(config).unwrap();
    let error = storage
        .read_snapshot()
        .pbft_execution_schedule_raw()
        .unwrap_err();
    assert!(error.downcast_ref::<StorageError>().is_some());
    assert!(error.to_string().contains("Missing column family"));
}

#[test]
fn native_predecessor_snapshot_raw_methods_preserve_values() {
    let config = config();
    let storage = Storage::new(config).unwrap();
    let number = 0x0102_0304_0506_0708_u64;
    let native_key = [b"rustaxa:dpos_snapshot:".as_slice(), &number.to_le_bytes()].concat();
    let pairing_key = b"rustaxa:concrete_state_pairing:v1";
    let missing = storage.read_snapshot();
    assert_eq!(missing.dpos_snapshot_raw(number).unwrap(), None);
    assert_eq!(missing.concrete_state_pairing_raw().unwrap(), None);
    let mut batch = storage.create_write_batch();
    storage
        .batch_put_raw(&mut batch, Column::FinalChainMeta, &native_key, &[])
        .unwrap();
    storage
        .batch_put_raw(&mut batch, Column::FinalChainMeta, pairing_key, &[])
        .unwrap();
    storage.commit_write_batch_with_sync(batch, false).unwrap();
    let empty = storage.read_snapshot();
    let mut batch = storage.create_write_batch();
    storage
        .batch_put_raw(&mut batch, Column::FinalChainMeta, &native_key, &[1, 2, 3])
        .unwrap();
    storage
        .batch_put_raw(&mut batch, Column::FinalChainMeta, pairing_key, &[4, 5, 6])
        .unwrap();
    storage.commit_write_batch_with_sync(batch, false).unwrap();
    assert_eq!(missing.dpos_snapshot_raw(number).unwrap(), None);
    assert_eq!(missing.concrete_state_pairing_raw().unwrap(), None);
    assert_eq!(empty.dpos_snapshot_raw(number).unwrap(), Some(vec![]));
    assert_eq!(empty.concrete_state_pairing_raw().unwrap(), Some(vec![]));
    let fresh = storage.read_snapshot();
    assert_eq!(
        fresh.dpos_snapshot_raw(number).unwrap(),
        Some(vec![1, 2, 3])
    );
    assert_eq!(
        fresh.concrete_state_pairing_raw().unwrap(),
        Some(vec![4, 5, 6])
    );
    assert_eq!(
        storage.final_chain().dpos_snapshot_raw(number).unwrap(),
        fresh.dpos_snapshot_raw(number).unwrap()
    );
    assert_eq!(
        storage.final_chain().concrete_state_pairing_raw().unwrap(),
        fresh.concrete_state_pairing_raw().unwrap()
    );
}

#[test]
fn native_predecessor_snapshot_raw_methods_propagate_backend_errors() {
    let mut config = config();
    config
        .column_families
        .retain(|column| *column != Column::FinalChainMeta);
    let storage = Storage::new(config).unwrap();
    let snapshot = storage.read_snapshot();
    for result in [
        snapshot.dpos_snapshot_raw(1),
        snapshot.concrete_state_pairing_raw(),
    ] {
        let error = result.unwrap_err();
        assert!(error.downcast_ref::<StorageError>().is_some());
        assert!(error.to_string().contains("Missing column family"));
    }
}
