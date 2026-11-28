use anyhow::{Context, Result};
use ethereum_types::H256;
use rlp::Rlp;
use rustaxa_storage::{Column, Config, StatusField, Storage};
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
        .unwrap_or_else(|| "/data/taraxa/db".to_string());
    println!("=== Taraxa Chain Diagnostic Tool ===");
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
    let in_nonfinalized = storage.dag().exists(hash)?;
    let in_period = storage.dag().period(hash);
    match (in_nonfinalized, &in_period) {
        (true, Ok((period, pos))) => {
            println!("EXISTS (finalized period {period}, pos {pos})");
        }
        (true, Err(_)) => {
            println!("EXISTS (non-finalized)");
        }
        (false, _) => {
            println!("⚠ MISSING from database!");
        }
    }
    Ok(())
}

fn analyze_dag_block(storage: &Storage, hash: H256, indent: &str) -> Result<()> {
    println!("{indent}Hash: {hash:?}");
    let in_nonfinalized = storage.dag().exists(hash)?;
    let in_period = storage.dag().period(hash);
    match (in_nonfinalized, &in_period) {
        (true, Ok((period, pos))) => {
            println!("{indent}Status: finalized (period {period}, pos {pos})")
        }
        (true, Err(_)) => println!("{indent}Status: non-finalized"),
        (false, _) => {
            println!("{indent}Status: ⚠ MISSING!");
            return Ok(());
        }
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
            match get_proposal_period_seek(storage, block.level)? {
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
    // PBFT head is stored in pbft_head with key = zero hash, value = JSON string
    let zero_hash = H256::zero();
    match storage.pbft().head(zero_hash)? {
        Some(data) => {
            let json_str = String::from_utf8_lossy(&data);
            let size = extract_json_u64(&json_str, "size").unwrap_or(0);
            let last_hash_str =
                extract_json_string(&json_str, "last_pbft_block_hash").unwrap_or_default();
            let last_hash = if last_hash_str.len() == 66 {
                H256::from_slice(&hex_decode(&last_hash_str[2..]).unwrap_or_default())
            } else if last_hash_str.len() == 64 {
                H256::from_slice(&hex_decode(last_hash_str).unwrap_or_default())
            } else {
                H256::zero()
            };
            Ok((size, last_hash))
        }
        None => {
            // Fallback: iterate pbft_head to find entries
            eprintln!("  [debug] pbft_head: zero-hash key not found, iterating column...");
            for res in storage.iter(Column::PbftHead) {
                let (key, value) = res?;
                let json_str = String::from_utf8_lossy(&value);
                eprintln!(
                    "  [debug] pbft_head key: {} bytes, value preview: {:.200}",
                    key.len(),
                    json_str
                );
                let size = extract_json_u64(&json_str, "size").unwrap_or(0);
                if size > 0 {
                    let last_hash_str =
                        extract_json_string(&json_str, "last_pbft_block_hash").unwrap_or_default();
                    let last_hash = if last_hash_str.len() == 66 {
                        H256::from_slice(&hex_decode(&last_hash_str[2..]).unwrap_or_default())
                    } else if last_hash_str.len() == 64 {
                        H256::from_slice(&hex_decode(last_hash_str).unwrap_or_default())
                    } else {
                        H256::zero()
                    };
                    return Ok((size, last_hash));
                }
            }
            Ok((0, H256::zero()))
        }
    }
}

fn extract_json_u64(json: &str, key: &str) -> Option<u64> {
    let pattern = format!("\"{key}\"");
    let key_pos = json.find(&pattern)?;
    let after_key = &json[key_pos + pattern.len()..];
    let colon_pos = after_key.find(':')?;
    let rest = after_key[colon_pos + 1..].trim_start();
    let end = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    rest[..end].parse().ok()
}

fn extract_json_string<'a>(json: &'a str, key: &str) -> Option<&'a str> {
    let pattern = format!("\"{key}\"");
    let key_pos = json.find(&pattern)?;
    let after_key = &json[key_pos + pattern.len()..];
    let colon_pos = after_key.find(':')?;
    let rest = after_key[colon_pos + 1..].trim_start();
    if rest.starts_with('"') {
        let start = 1;
        let end = rest[start..].find('"')? + start;
        Some(&rest[start..end])
    } else {
        None
    }
}

fn hex_decode(s: &str) -> Option<Vec<u8>> {
    let mut bytes = Vec::with_capacity(s.len() / 2);
    for i in (0..s.len()).step_by(2) {
        bytes.push(u8::from_str_radix(&s[i..i + 2], 16).ok()?);
    }
    Some(bytes)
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
    let dag_count = if dag_blocks_rlp.is_empty() {
        0
    } else if dag_blocks_rlp.is_list() {
        dag_blocks_rlp.item_count().unwrap_or(0)
    } else {
        0
    };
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

fn keccak256(data: &[u8]) -> H256 {
    use tiny_keccak::{Hasher, Keccak};
    let mut hasher = Keccak::v256();
    hasher.update(data);
    let mut output = [0u8; 32];
    hasher.finalize(&mut output);
    H256::from(output)
}

/// Recover the Ethereum address from a 65-byte signature over a message hash.
/// Replicates the C++ `dev::recover(sig, msg)` → `right160(sha3(pubkey))` pattern.
fn ecrecover_address(sig: &[u8], msg: &H256) -> Option<[u8; 20]> {
    use k256::ecdsa::{RecoveryId, Signature, VerifyingKey};
    if sig.len() != 65 {
        return None;
    }
    let recovery_id = RecoveryId::try_from(sig[64] % 4).ok()?;
    let signature = Signature::try_from(&sig[..64]).ok()?;
    let recovered_key =
        VerifyingKey::recover_from_prehash(msg.as_bytes(), &signature, recovery_id).ok()?;
    let uncompressed = recovered_key.to_encoded_point(false);
    // Skip the 0x04 prefix byte, hash the 64-byte public key
    let pubkey_hash = keccak256(&uncompressed.as_bytes()[1..]);
    let mut addr = [0u8; 20];
    addr.copy_from_slice(&pubkey_hash.as_bytes()[12..]);
    Some(addr)
}

/// Recover the sender address from a DagBlock's RLP-encoded data.
/// DagBlock RLP: [pivot, level, timestamp, vdf, tips, trxs, sig(65), gas_estimation]
/// The signing message is sha3 of RLP without the signature (fields 0-5 + 7).
fn recover_dag_block_sender(block_rlp: &[u8]) -> Option<[u8; 20]> {
    let rlp = Rlp::new(block_rlp);
    let sig: Vec<u8> = rlp.val_at(6).ok()?;

    // Reconstruct RLP without signature (positions 0-5 + 7)
    let mut stream = rlp::RlpStream::new_list(7);
    for i in [0usize, 1, 2, 3, 4, 5] {
        stream.append_raw(rlp.at(i).ok()?.as_raw(), 1);
    }
    stream.append_raw(rlp.at(7).ok()?.as_raw(), 1);
    let msg = keccak256(&stream.out());

    ecrecover_address(&sig, &msg)
}

/// Recover the proposer address from a PbftBlock's RLP-encoded data.
/// PbftBlock RLP: [prev_hash, pivot, order_hash, final_chain_hash, period, timestamp,
///                 reward_votes, (extra_data?), signature]
/// Signature is always the LAST field. Message is sha3 of RLP without the last field.
fn recover_pbft_block_proposer(block_rlp: &[u8]) -> Option<[u8; 20]> {
    let rlp = Rlp::new(block_rlp);
    let item_count = rlp.item_count().ok()?;
    if item_count < 8 {
        return None;
    }
    // Signature is always the last field
    let sig: Vec<u8> = rlp.val_at(item_count - 1).ok()?;

    // Reconstruct RLP without the signature (all fields except last)
    let mut stream = rlp::RlpStream::new_list(item_count - 1);
    for i in 0..item_count - 1 {
        stream.append_raw(rlp.at(i).ok()?.as_raw(), 1);
    }
    let msg = keccak256(&stream.out());

    ecrecover_address(&sig, &msg)
}

/// Replicate C++ getProposalPeriodForDagLevel() using Seek (first key >= level).
fn get_proposal_period_seek(storage: &Storage, level: u64) -> Result<Option<u64>> {
    match storage.seek_forward(Column::ProposalPeriodLevelsMap, &level.to_le_bytes())? {
        Some((_key, value)) => {
            if value.len() != 8 {
                return Ok(None);
            }
            let mut buf = [0u8; 8];
            buf.copy_from_slice(&value);
            Ok(Some(u64::from_le_bytes(buf)))
        }
        None => Ok(None),
    }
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
