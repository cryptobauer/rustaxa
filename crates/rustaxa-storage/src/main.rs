use anyhow::{Context, Result};
use ethereum_types::H256;
use rlp::Rlp;
use rustaxa_storage::{Column, Config, StatusField, Storage};
use rustaxa_types::keccak256;
use std::collections::HashMap;
use std::path::PathBuf;

mod diagnostics;

// PeriodData RLP positions
const PBFT_BLOCK_POS: usize = 0;
const DAG_BLOCKS_POS: usize = 2;

// PbftBlock RLP positions
const PBFT_PREV_HASH_POS: usize = 0;
const PBFT_PIVOT_DAG_POS: usize = 1;
const PBFT_PERIOD_POS: usize = 4;
const PBFT_TIMESTAMP_POS: usize = 5;

fn h256_short(h: &H256) -> String {
    format!(
        "{:#010x}…",
        h.as_bytes()[0..4]
            .iter()
            .fold(0u32, |acc, &b| acc << 8 | b as u32)
    )
}

fn decode_pbft_block_fields(rlp_bytes: &[u8]) -> Result<(H256, H256, u64, u64)> {
    let rlp = Rlp::new(rlp_bytes);
    let prev_hash: H256 = rlp.val_at(PBFT_PREV_HASH_POS)?;
    let pivot_dag: H256 = rlp.val_at(PBFT_PIVOT_DAG_POS)?;
    let period: u64 = rlp.val_at(PBFT_PERIOD_POS)?;
    let timestamp: u64 = rlp.val_at(PBFT_TIMESTAMP_POS)?;
    Ok((prev_hash, pivot_dag, period, timestamp))
}

fn main() -> Result<()> {
    let db_path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "/data/rustaxa/db".to_string());
    println!("=== Rustaxa Chain Diagnostic Tool ===");
    println!("Database path: {db_path}");

    let mut config = Config::new(
        PathBuf::from(&db_path)
            .parent()
            .unwrap_or(std::path::Path::new(&db_path))
            .to_path_buf(),
    );
    config.db_path = PathBuf::from(&db_path);
    config.create_if_missing = false;
    config.create_missing_column_families = false;

    let storage = Storage::new(config).context("Failed to open database")?;
    diagnostics::report(&storage)
}

fn check_dag_block_existence_inline(storage: &Storage, hash: H256) -> Result<()> {
    if let Some((period, pos)) = storage
        .dag()
        .period_optional(hash)
        .with_context(|| format!("invalid finalized DAG location for {hash:?}"))?
    {
        println!("EXISTS (finalized period {period}, pos {pos})");
    } else if storage.dag().exists(hash)? {
        println!("EXISTS (non-finalized)");
    } else {
        println!("⚠ MISSING from database!");
    }
    Ok(())
}

fn analyze_dag_block(storage: &Storage, hash: H256, indent: &str) -> Result<()> {
    println!("{indent}Hash: {hash:?}");
    if let Some((period, pos)) = storage
        .dag()
        .period_optional(hash)
        .with_context(|| format!("invalid finalized DAG location for {hash:?}"))?
    {
        println!("{indent}Status: finalized (period {period}, pos {pos})");
    } else if storage.dag().exists(hash)? {
        println!("{indent}Status: non-finalized");
    } else {
        println!("{indent}Status: ⚠ MISSING!");
        return Ok(());
    }
    match storage.dag().by_hash(hash) {
        Ok(block) => {
            println!("{indent}Level: {}", block.level);
            println!("{indent}Pivot: {:?}", block.pivot);
            println!("{indent}Tips: {} tips", block.tips.len());
            println!("{indent}Transactions: {}", block.transactions.len());
            println!("{indent}Timestamp: {}", format_timestamp(block.timestamp));
            // Check pivot exists
            if !block.pivot.is_zero() {
                let pivot_exists = storage.dag().exists(block.pivot)?;
                println!("{indent}Pivot exists: {pivot_exists}");
            }
            // Check proposal period for this level (using Seek semantics like C++)
            match storage.dag().proposal_period_at_level(block.level)? {
                Some(pp) => println!(
                    "{indent}Proposal period for level {} (Seek): {pp}",
                    block.level
                ),
                None => println!(
                    "{indent}Proposal period for level {} (Seek): ⚠ NOT SET",
                    block.level
                ),
            }
        }
        Err(e) => println!("{indent}Could not decode block: {e}"),
    }
    Ok(())
}

fn read_last_block_number(storage: &Storage) -> Result<u64> {
    // DBMetaKeys::LAST_NUMBER = 1, stored in final_chain_meta
    // C++ enum class is sizeof(int) = 4 bytes
    let key_4 = 1i32.to_le_bytes();
    if let Some(bytes) = storage.get_raw(Column::FinalChainMeta, &key_4)? {
        if bytes.len() >= 8 {
            let mut buf = [0u8; 8];
            buf.copy_from_slice(&bytes[..8]);
            return Ok(u64::from_le_bytes(buf));
        } else if bytes.len() >= 4 {
            let mut buf = [0u8; 4];
            buf.copy_from_slice(&bytes[..4]);
            return Ok(u32::from_le_bytes(buf) as u64);
        }
    }
    // Fallback: try iterating for any key
    eprintln!("  [debug] final_chain_meta: key [1,0,0,0] not found, iterating column...");
    for res in storage.iter(Column::FinalChainMeta) {
        let (key, value) = res?;
        eprintln!(
            "  [debug] final_chain_meta key: {:?} ({} bytes), value: {} bytes",
            &*key,
            key.len(),
            value.len()
        );
        if value.len() >= 8 {
            let mut buf = [0u8; 8];
            buf.copy_from_slice(&value[..8]);
            let num = u64::from_le_bytes(buf);
            eprintln!("  [debug]   as u64: {num}");
        }
        if value.len() >= 4 {
            let mut buf = [0u8; 4];
            buf.copy_from_slice(&value[..4]);
            let num = u32::from_le_bytes(buf);
            eprintln!("  [debug]   as u32: {num}");
        }
    }
    Ok(0)
}

fn read_pbft_chain_head(storage: &Storage) -> Result<(u64, H256)> {
    let Some(raw) = storage.pbft().head(H256::zero())? else {
        return Ok((0, H256::zero()));
    };
    let head: serde_json::Value = serde_json::from_slice(&raw).context("invalid PBFT head JSON")?;
    let size = head["size"].as_u64().context("invalid PBFT head size")?;
    let hash = head["last_pbft_block_hash"]
        .as_str()
        .context("missing PBFT head hash")?;
    let hash = hash.strip_prefix("0x").unwrap_or(hash);
    anyhow::ensure!(
        hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid PBFT head hash"
    );
    Ok((size, hash.parse().context("invalid PBFT head hash")?))
}

fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

struct PeriodSummary {
    period: u64,
    prev_hash: H256,
    pivot_dag: H256,
    timestamp: u64,
    dag_count: usize,
    txn_count: usize,
}

fn read_period_summary(storage: &Storage, p: u64) -> Result<Option<PeriodSummary>> {
    let raw = storage.period().data_raw(p)?;
    if raw.is_empty() {
        return Ok(None);
    }
    let period_rlp = Rlp::new(&raw);
    let pbft_rlp = period_rlp.at(PBFT_BLOCK_POS)?;
    let (prev_hash, pivot_dag, period, timestamp) = decode_pbft_block_fields(pbft_rlp.as_raw())?;
    let dag_blocks_rlp = period_rlp.at(DAG_BLOCKS_POS)?;
    let dag_count = dag_block_count(&dag_blocks_rlp)?;
    // Transactions at position 3
    let txn_count = if period_rlp.item_count().unwrap_or(0) > 3 {
        let txns_rlp = period_rlp.at(3)?;
        if txns_rlp.is_list() {
            txns_rlp.item_count().unwrap_or(0)
        } else {
            0
        }
    } else {
        0
    };
    Ok(Some(PeriodSummary {
        period,
        prev_hash,
        pivot_dag,
        timestamp,
        dag_count,
        txn_count,
    }))
}

fn dag_block_count(bundle: &Rlp<'_>) -> Result<usize> {
    if bundle.is_empty() {
        return Ok(0);
    }
    anyhow::ensure!(
        bundle.item_count()? == 3,
        "invalid finalized DAG bundle field count"
    );
    Ok(bundle.at(2)?.item_count()?)
}

fn format_timestamp(ts: u64) -> String {
    // Convert epoch seconds to a readable date
    let days = ts / 86400;
    let h = (ts % 86400) / 3600;
    let m = (ts % 3600) / 60;
    let s = ts % 60;
    // Days since 1970-01-01
    let (year, month, day) = days_to_date(days);
    format!("{year}-{month:02}-{day:02} {h:02}:{m:02}:{s:02} UTC")
}

fn days_to_date(days: u64) -> (u64, u64, u64) {
    // Civil days to Y/M/D (Euclidean affine algorithm)
    let z = days + 719468;
    let era = z / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let yr = if mo <= 2 { y + 1 } else { y };
    (yr, mo, d)
}

fn print_section(title: &str) {
    println!("--- {title} ---");
}

/// Find the last mapping level that maps to the given period.
/// The proposal_period_levels_map stores: (anchor_level + kMaxLevelsPerPeriod) → period
/// We scan backward through the map to find the entry for our target period.
fn find_last_mapping_level(storage: &Storage, target_period: u64) -> Result<u64> {
    // Scan recent levels from the DAG level index
    let last_level = storage.dag().last_level()?;
    let scan_start = last_level.saturating_sub(500);
    let mut best_level = 0u64;
    for lvl in scan_start..=last_level {
        if let Some(period) = storage.dag().proposal_period_at_level(lvl)?
            && period == target_period
        {
            best_level = lvl;
        }
    }
    if best_level > 0 {
        return Ok(best_level);
    }
    // Fallback: iterate the whole column
    for res in storage.iter(Column::ProposalPeriodLevelsMap) {
        let (key, value) = res?;
        if key.len() == 8 && value.len() == 8 {
            let mut k = [0u8; 8];
            let mut v = [0u8; 8];
            k.copy_from_slice(&key);
            v.copy_from_slice(&value);
            let period = u64::from_le_bytes(v);
            if period == target_period {
                best_level = u64::from_le_bytes(k);
            }
        }
    }
    Ok(best_level)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_legacy_head_and_rejects_invalid_hash_bytes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let storage = Storage::new(Config::new(dir.path().into()))?;
        let expected = H256::repeat_byte(0xa1);
        for text in [format!("{expected:x}"), format!("{expected:#x}")] {
            let head = serde_json::json!({"last_pbft_block_hash": text, "size": 21});
            storage
                .pbft()
                .write_head(H256::zero(), &serde_json::to_vec(&head)?)?;
            assert_eq!(read_pbft_chain_head(&storage)?, (21, expected));
        }
        for text in ["g".repeat(64), "a".to_owned() + &"é".repeat(31) + "a"] {
            let head = serde_json::json!({"last_pbft_block_hash": text, "size": 21});
            storage
                .pbft()
                .write_head(H256::zero(), &serde_json::to_vec(&head)?)?;
            assert!(read_pbft_chain_head(&storage).is_err());
        }
        Ok(())
    }
}
