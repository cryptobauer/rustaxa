use super::*;

#[test]
fn database_write_buffer_budget_applies_across_columns_after_reopen() -> Result<()> {
    check_buffer_budget(7 * 1024 * 1024, false)?;
    check_buffer_budget(128 * 1024 * 1024, true)
}

fn check_buffer_budget(bytes: usize, filters: bool) -> Result<()> {
    let path = unique_temp_dir("buffer_budget");
    let mut config = Config::new(path.clone());
    config.db_write_buffer_size = bytes;
    let check_options = || -> Result<()> {
        let options_path = fs::read_dir(&config.db_path)?
            .collect::<std::io::Result<Vec<_>>>()?
            .into_iter()
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("OPTIONS-")
            })
            .max()
            .expect("RocksDB should persist options");
        let options = fs::read_to_string(options_path)?;
        for column in &config.column_families {
            let header = format!("[CFOptions \"{}\"]", column.name());
            let section = options
                .split_once(&header)
                .unwrap()
                .1
                .split('[')
                .next()
                .unwrap();
            let setting = |name: &str| {
                section
                    .lines()
                    .find_map(|line| line.trim().strip_prefix(name))
                    .unwrap()
            };
            let enabled = filters
                && matches!(
                    column,
                    Column::TrxPeriod | Column::FinalChainReceiptByTrxHash
                );
            let table = format!("[TableOptions/BlockBasedTable \"{}\"]", column.name());
            let policy = options
                .split_once(&table)
                .unwrap()
                .1
                .split('[')
                .next()
                .unwrap()
                .lines()
                .find_map(|line| line.trim().strip_prefix("filter_policy="))
                .unwrap();
            assert_eq!(policy == "bloomfilter", enabled);
            assert_eq!(
                setting("memtable_whole_key_filtering="),
                enabled.to_string()
            );
            assert_eq!(
                setting("memtable_prefix_bloom_size_ratio=").parse::<f64>()?,
                if enabled { 0.01 } else { 0.0 }
            );
        }
        let mut db_budget = None;
        let mut column_buffers = Vec::new();
        for line in options.lines().map(str::trim) {
            if let Some(value) = line.strip_prefix("db_write_buffer_size=") {
                db_budget = Some(value.parse::<usize>()?);
            }
            if let Some(value) = line.strip_prefix("write_buffer_size=") {
                column_buffers.push(value.parse::<usize>()?);
            }
        }
        assert_eq!(db_budget, Some(config.db_write_buffer_size));
        assert_eq!(column_buffers.len(), config.column_families.len());
        assert!(
            column_buffers
                .iter()
                .all(|&value| value != config.db_write_buffer_size)
        );
        Ok(())
    };
    let storage = Storage::new(config.clone())?;
    check_options()?;
    drop(storage);
    let storage = Storage::open_existing(config.clone())?;
    check_options()?;
    drop(storage);
    fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn numeric_columns_reject_invalid_keys_and_keep_numeric_order_after_reopen() -> Result<()> {
    let (path, storage) = storage_at("numeric_key_width");
    let col = Column::PeriodData;
    let valid = 255u64.to_le_bytes();
    storage.put(col, &valid, b"first")?;
    storage.put(col, &256u64.to_le_bytes(), b"second")?;
    let invalid = &[1_u8];
    assert!(storage.get_raw(col, invalid).is_err());
    assert!(storage.exist(col, invalid).is_err());
    assert!(storage.seek_forward(col, invalid).is_err());
    assert!(storage.get_at_or_before(col, invalid).is_err());
    assert!(storage.read_snapshot().get(col, invalid).is_err());
    assert!(storage.put(col, invalid, b"invalid").is_err());
    assert!(storage.delete(col, invalid).is_err());
    let mut batch = storage.create_write_batch();
    assert!(
        storage
            .batch_put_raw(&mut batch, col, invalid, b"invalid")
            .is_err()
    );
    assert!(storage.batch_delete_raw(&mut batch, col, invalid).is_err());
    assert!(
        storage
            .batch_delete_range_raw(&mut batch, col, invalid, &valid)
            .is_err()
    );
    assert!(
        storage
            .batch_delete_range_raw(&mut batch, col, &valid, invalid)
            .is_err()
    );
    assert!(batch.is_empty());
    drop(storage);
    let storage = Storage::open_existing(Config::new(path.clone()))?;
    let values = storage
        .iter(col)
        .map(|row| row.map(|(_, value)| value.into_vec()))
        .collect::<Result<Vec<_>>>()?;
    assert_eq!(values, [b"first".to_vec(), b"second".to_vec()]);
    drop(storage);
    fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn malformed_child_preserves_period_and_reverse_indexes_after_reopen() -> Result<()> {
    // The transaction list contains one valid item and an incomplete string.
    let period = [0xc9, 0xc0, 0xc0, 0xc3, 0xc0, 0xc0, 0xc0, 0xc2, 0x01, 0x81];
    let (path, storage) = storage_at("incomplete_prune_list");
    let key = 1u64.to_le_bytes();
    let pbft = keccak256(&[0xc0]);
    let transaction = keccak256(&[1]);
    let rows = [
        (Column::PeriodData, key.as_slice(), period.as_slice()),
        (Column::PbftBlockPeriod, pbft.as_bytes(), &key[..]),
        (
            Column::TrxPeriod,
            transaction.as_bytes(),
            b"index".as_slice(),
        ),
        (
            Column::FinalChainReceiptByTrxHash,
            transaction.as_bytes(),
            b"receipt".as_slice(),
        ),
    ];
    for (column, key, value) in rows {
        storage.put(column, key, value)?;
    }
    assert!(
        storage
            .prune_light_history(LightHistoryPruneRequest {
                end_period_exclusive: 2,
                first_retained_dag_level: 0,
                live_cleanup: true,
                non_block_periods_to_keep: 1,
            })
            .is_err()
    );
    drop(storage);
    let storage = Storage::open_existing(Config::new(path.clone()))?;
    for (column, key, value) in rows {
        assert_eq!(storage.get_raw(column, key)?.as_deref(), Some(value));
    }
    drop(storage);
    fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn prune_accepts_both_historical_period_layouts() -> Result<()> {
    let (path, storage) = storage_at("period_layouts");
    let four_fields = period_data_with_transactions(&[&[1]]);
    let mut five_fields = rlp::RlpStream::new_list(5);
    for field in rlp::Rlp::new(&four_fields).iter() {
        five_fields.append_raw(field.as_raw(), 1);
    }
    five_fields.begin_list(0);
    storage.period().write(1, &four_fields)?;
    storage.period().write(2, &five_fields.out())?;
    assert!(
        storage
            .prune_light_history(LightHistoryPruneRequest {
                end_period_exclusive: 3,
                first_retained_dag_level: 0,
                live_cleanup: true,
                non_block_periods_to_keep: 1,
            })?
            .changed
    );
    assert!(storage.iter(Column::PeriodData).next().is_none());
    drop(storage);
    fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn descriptor_comparator_releases_after_close_and_failed_open() -> Result<()> {
    use std::sync::atomic::AtomicUsize;

    use rocksdb::{ColumnFamilyDescriptor, DB};

    struct DropCount(Arc<AtomicUsize>);

    impl Drop for DropCount {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    let dir = tempfile::tempdir()?;
    let drops = Arc::new(AtomicUsize::new(0));
    let descriptor = || {
        let count = DropCount(drops.clone());
        let mut options = Options::default();
        options.set_comparator(
            "test.ordered",
            Box::new(move |left, right| {
                let _keep_alive = &count;
                left.cmp(right)
            }),
        );
        ColumnFamilyDescriptor::new("ordered", options)
    };
    let mut options = Options::default();
    options.create_if_missing(true);
    options.create_missing_column_families(true);
    let db = DB::open_cf_descriptors(&options, dir.path(), [descriptor()])?;
    let family = db.cf_handle("ordered").unwrap();
    db.put_cf(&family, b"b", b"2")?;
    db.put_cf(&family, b"a", b"1")?;
    assert_eq!(drops.load(Ordering::Relaxed), 0);
    drop(db);
    assert_eq!(drops.load(Ordering::Relaxed), 1);

    options.create_missing_column_families(false);
    let missing = ColumnFamilyDescriptor::new("missing", Options::default());
    assert!(DB::open_cf_descriptors(&options, dir.path(), [descriptor(), missing]).is_err());
    assert_eq!(drops.load(Ordering::Relaxed), 2);
    Ok(())
}

#[test]
fn hash_index_filters_preserve_snapshots_and_reopened_rows() -> Result<()> {
    let (path, storage) = storage_at("hash_index_filters");
    let columns = [Column::TrxPeriod, Column::FinalChainReceiptByTrxHash];
    let key = [0x64; 32];
    let mut sibling = key;
    sibling[31] += 1;
    for column in columns {
        assert!(storage.get_raw(column, &key)?.is_none());
        storage.put(column, &key, b"first")?;
        let family = storage.db.raw.cf_handle(column.name()).unwrap();
        storage.db.raw.flush_cf(&family)?;
        let snapshot = storage.read_snapshot();
        storage.put(column, &sibling, b"sibling")?;
        assert_eq!(storage.get_raw(column, &key)?, Some(b"first".to_vec()));
        storage.db.raw.flush_cf(&family)?;
        assert_eq!(storage.get_raw(column, &key)?, Some(b"first".to_vec()));
        storage.delete(column, &key)?;
        assert!(storage.get_raw(column, &key)?.is_none());
        assert!(snapshot.get(column, &sibling)?.is_none());
        assert_eq!(snapshot.get(column, &key)?.as_deref(), Some(&b"first"[..]));
    }
    drop(storage);
    // The low-budget reader must still read tables made with filters.
    let mut config = Config::new(path.clone());
    config.db_write_buffer_size = 7 * 1024 * 1024;
    let storage = Storage::open_existing(config)?;
    for column in columns {
        assert!(storage.get_raw(column, &key)?.is_none());
        assert_eq!(
            storage.get_raw(column, &sibling)?,
            Some(b"sibling".to_vec())
        );
        storage.put(column, &key, b"next")?;
        let family = storage.db.raw.cf_handle(column.name()).unwrap();
        storage.db.raw.flush_cf(&family)?;
    }
    drop(storage);
    let storage = Storage::open_existing(Config::new(path.clone()))?;
    for column in columns {
        assert_eq!(storage.get_raw(column, &key)?, Some(b"next".to_vec()));
    }
    drop(storage);
    fs::remove_dir_all(path)?;
    Ok(())
}
