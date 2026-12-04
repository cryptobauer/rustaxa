//! Upstream StateAPI latest account and slot values.

use rocksdb::{DB, ReadOptions, WriteBatch, WriteOptions};
use rustaxa_types::concrete_state::ConcreteReadError;

use super::codec::corrupt;
use super::writer::{PreparedConcreteState, io};

pub(super) const VERIFIED: &[u8] = b"rustaxa_latest_trie_value_views_v1";
pub(super) const STATUS: &[u8] = b"most_recent_trie_value_views_status";

pub(super) fn append(
    db: &DB,
    prepared: &PreparedConcreteState,
    batch: &mut WriteBatch,
    fresh: bool,
) -> Result<(), ConcreteReadError> {
    if fresh {
        batch.put(STATUS, b"enabled");
        batch.put(VERIFIED, b"1");
    } else {
        match db.get(STATUS).map_err(io)?.as_deref() {
            Some(b"enabled") => (),
            Some(b"disabled" | b"disabling") | None => return Ok(()),
            _ => return Err(corrupt("unknown latest trie value views status")),
        }
    }
    let accounts = db
        .cf_handle("6")
        .ok_or_else(|| corrupt("missing latest account values column"))?;
    let slots = db
        .cf_handle("7")
        .ok_or_else(|| corrupt("missing latest storage values column"))?;
    for (row, value) in &prepared.rows {
        let latest = match row.column {
            "3" => &accounts,
            "5" => &slots,
            _ => continue,
        };
        let key: &[u8; 40] = row
            .key
            .as_slice()
            .try_into()
            .map_err(|_| corrupt("invalid concrete version key"))?;
        // Upstream retains a zero-length value when a key is deleted.
        batch.put_cf(latest, &key[..32], value);
    }
    Ok(())
}

pub(super) fn check_columns(db: DB) -> Result<DB, ConcreteReadError> {
    let state = db.get(STATUS).map_err(io)?;
    let disabled = match state.as_deref() {
        Some(b"disabled" | b"disabling") => true,
        Some(b"enabled") | None => false,
        _ => return Err(corrupt("unknown latest trie value views status")),
    };
    for name in super::writer::REQUIRED_COLUMNS {
        if disabled && matches!(*name, "6" | "7") {
            continue;
        }
        if db.cf_handle(name).is_none() {
            return Err(corrupt(format!(
                "concrete state column family {name:?} is missing"
            )));
        }
    }
    Ok(db)
}

pub(super) fn initialize(db: &DB, period: u64) -> Result<(), ConcreteReadError> {
    match db.get(STATUS).map_err(io)?.as_deref() {
        Some(b"disabled" | b"disabling") => return Ok(()),
        Some(b"enabled") if db.get(VERIFIED).map_err(io)?.as_deref() == Some(b"1") => return Ok(()),
        Some(b"enabled") | None => (),
        _ => return Err(corrupt("unknown latest trie value views status")),
    }
    let mut options = WriteOptions::default();
    options.set_sync(true);
    let mut batch = WriteBatch::default();
    // If a repair needs several batches, upstream must not use a partial view.
    batch.delete(STATUS);
    let flush = |batch: &mut WriteBatch| -> Result<(), ConcreteReadError> {
        if batch.size_in_bytes() >= 4 * 1024 * 1024 {
            db.write_opt(std::mem::take(batch), &options).map_err(io)?;
        }
        Ok(())
    };
    let read = || {
        let mut options = ReadOptions::default();
        options.fill_cache(false);
        options
    };
    let head_version = period.to_be_bytes();
    for (versions, latest) in [("3", "6"), ("5", "7")] {
        let source = db
            .cf_handle(versions)
            .ok_or_else(|| corrupt("missing versioned trie values column"))?;
        let destination = db
            .cf_handle(latest)
            .ok_or_else(|| corrupt("missing latest trie values column"))?;
        let mut rows = db.raw_iterator_cf_opt(&source, read());
        let mut current = db.raw_iterator_cf_opt(&destination, read());
        rows.seek_to_last();
        current.seek_to_last();
        let mut previous = None;
        while let Some((key, value)) = rows.item() {
            let versioned: &[u8; 40] = key
                .try_into()
                .map_err(|_| corrupt("invalid concrete version key"))?;
            let (hash, version) = versioned
                .split_first_chunk::<32>()
                .expect("40-byte version key");
            if version <= head_version.as_slice() && previous.as_ref() != Some(hash) {
                previous = Some(*hash);
                while let Some(extra) = current.key().filter(|k| *k > hash.as_slice()) {
                    batch.delete_cf(&destination, extra);
                    flush(&mut batch)?;
                    current.prev();
                }
                if current.key() == Some(hash) {
                    if current.value() != Some(value) {
                        batch.put_cf(&destination, hash, value);
                    }
                    current.prev();
                } else {
                    batch.put_cf(&destination, hash, value);
                }
                flush(&mut batch)?;
            }
            rows.prev();
        }
        rows.status().map_err(io)?;
        while let Some(extra) = current.key() {
            batch.delete_cf(&destination, extra);
            flush(&mut batch)?;
            current.prev();
        }
        current.status().map_err(io)?;
    }
    batch.put(STATUS, b"enabled");
    batch.put(VERIFIED, b"1");
    db.write_opt(batch, &options).map_err(io)
}
