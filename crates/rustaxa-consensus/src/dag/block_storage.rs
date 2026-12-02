//! Reads, writes, and decodes canonical blocks, period mappings and counters.

use super::*;

const PBFT_BLOCK_POS_IN_PERIOD_DATA: usize = 0;

/// Storage lookup result for a canonical DAG block payload.
///
/// Missing blocks are represented with `found = false` and an empty payload so
/// C++ compatibility callers can preserve their public optional-return shape.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagBlockStorageLookup {
    pub found: bool,
    pub block_rlp: Vec<u8>,
}

/// Storage lookup result for proposal-period rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DagPeriodStorageLookup {
    pub found: bool,
    pub period: u64,
}

/// Storage lookup result for finalized DAG block period/position rows.
///
/// Missing rows are represented as `found = false` with zero values so C++
/// compatibility callers can preserve the legacy optional-return shape without
/// owning the storage lookup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DagBlockPeriodStorageLookup {
    pub found: bool,
    pub period: u64,
    pub position: u32,
}

/// Storage lookup result for hash rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DagHashStorageLookup {
    pub found: bool,
    pub hash: H256,
}

/// Persisted DAG block and edge counters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DagPersistenceCounters {
    pub dag_blocks: u64,
    pub dag_edges: u64,
}

/// Returns whether Rust storage contains a DAG block in non-finalized or
/// finalized storage.
pub fn dag_block_exists_in_storage(storage: &Storage, hash: H256) -> Result<bool> {
    storage
        .dag()
        .exists(hash)
        .context("DAG_STORAGE_BLOCK_EXISTS")
}

/// Loads canonical DAG block RLP from Rust storage.
///
/// Missing rows are returned as `found = false` rather than errors so C++
/// compatibility accessors can preserve their optional lookup shape.
pub fn load_dag_block_from_storage(storage: &Storage, hash: H256) -> Result<DagBlockStorageLookup> {
    let block_rlp = storage
        .dag()
        .by_hash_rlp_optional(hash)
        .context("DAG_STORAGE_BLOCK_LOAD")?;
    Ok(match block_rlp {
        Some(block_rlp) => DagBlockStorageLookup {
            found: true,
            block_rlp,
        },
        None => DagBlockStorageLookup {
            found: false,
            block_rlp: Vec::new(),
        },
    })
}

/// Persists one non-finalized DAG block through Rust storage.
///
/// The storage module updates persistent DAG block/edge counters atomically with
/// the payload write. The consensus bridge supplies the canonical block hash,
/// level, tip count, and RLP after validation succeeds.
pub fn save_dag_block_to_storage(
    storage: &Storage,
    hash: H256,
    level: u64,
    tips_count: u64,
    block_rlp: &[u8],
) -> Result<()> {
    storage
        .dag()
        .write(hash, level, tips_count, block_rlp)
        .context("DAG_STORAGE_BLOCK_SAVE")
}

/// Ensures the proposal-period mapping exists for `level`.
///
/// Returns true when a mapping write was required and false when the existing
/// lookup already resolves to `period`.
pub fn ensure_proposal_period_mapping(storage: &Storage, level: u64, period: u64) -> Result<bool> {
    let dag = storage.dag();
    if dag
        .proposal_period_at_level(level)
        .context("DAG_PROPOSAL_PERIOD_LOOKUP")?
        == Some(period)
    {
        return Ok(false);
    }
    dag.write_proposal_period_at_level(level, period)
        .context("DAG_PROPOSAL_PERIOD_WRITE")?;
    Ok(true)
}

/// Resolves the finalized proposal period for a DAG level through Rust storage.
///
/// Rust storage returns the first persisted `(level -> period)` row at or after
/// the requested level. Missing rows are reported as `found = false`.
pub fn proposal_period_for_level_from_storage(
    storage: &Storage,
    level: u64,
) -> Result<DagPeriodStorageLookup> {
    let period = storage
        .dag()
        .proposal_period_at_level(level)
        .context("DAG_PROPOSAL_PERIOD_LOOKUP")?;
    Ok(match period {
        Some(period) => DagPeriodStorageLookup {
            found: true,
            period,
        },
        None => DagPeriodStorageLookup {
            found: false,
            period: 0,
        },
    })
}

/// Resolves a finalized DAG block's persisted PBFT period and position.
///
/// Inputs:
/// - `storage`: Rust storage handle owned by the calling consensus runtime.
/// - `hash`: canonical DAG block hash.
///
/// Outputs:
/// - Returns `found = true` with `(period, position)` when the finalized DAG
///   index contains `hash`, otherwise returns `found = false`.
///
/// Invariants and edge behavior:
/// - This is the Rust-owned equivalent of the read portion of
///   `DbStorage::getDagBlockPeriod` for consensus shims.
/// - Corrupt storage or backend failures are propagated as errors rather than
///   being converted to a missing row.
pub fn dag_block_period_from_storage(
    storage: &Storage,
    hash: H256,
) -> Result<DagBlockPeriodStorageLookup> {
    let lookup = storage
        .dag()
        .period_optional(hash)
        .context("DAG_BLOCK_PERIOD_LOOKUP")?;
    Ok(match lookup {
        Some((period, position)) => DagBlockPeriodStorageLookup {
            found: true,
            period,
            position,
        },
        None => DagBlockPeriodStorageLookup {
            found: false,
            period: 0,
            position: 0,
        },
    })
}

/// Returns the canonical PBFT block hash for finalized `period`.
///
/// The hash is derived from item 0 of the canonical `PeriodData` RLP stored in
/// Rust storage. Missing period data returns `found = false`; corrupt period
/// data is an error.
pub fn period_block_hash_from_storage(
    storage: &Storage,
    period: u64,
) -> Result<DagHashStorageLookup> {
    let period_data = storage
        .period()
        .data_raw(period)
        .context("DAG_PERIOD_DATA_LOOKUP")?;
    let Some(hash) = period_block_hash_from_period_data(&period_data)? else {
        return Ok(DagHashStorageLookup {
            found: false,
            hash: H256::zero(),
        });
    };
    Ok(DagHashStorageLookup { found: true, hash })
}

fn period_block_hash_from_period_data(period_data_rlp: &[u8]) -> Result<Option<H256>> {
    if period_data_rlp.is_empty() {
        return Ok(None);
    }

    let period_rlp = Rlp::new(period_data_rlp);
    let pbft_block_rlp = period_rlp
        .at(PBFT_BLOCK_POS_IN_PERIOD_DATA)
        .context("PERIOD_DATA_PBFT_BLOCK_RLP")?;
    let link = PbftBlockLink::try_from(SignedPbftBlockRlp::new(pbft_block_rlp.as_raw()))
        .context("PERIOD_DATA_PBFT_BLOCK_HASH")?;
    Ok(Some(link.block_hash))
}

/// Reads persisted DAG counters directly from Rust storage.
pub fn dag_persistence_counters_from_storage(storage: &Storage) -> Result<DagPersistenceCounters> {
    let metadata = storage.metadata();
    Ok(DagPersistenceCounters {
        dag_blocks: metadata
            .status_field(StatusField::DagBlkCount as u8)
            .context("DAG_STORAGE_COUNTERS")?,
        dag_edges: metadata
            .status_field(StatusField::DagEdgeCount as u8)
            .context("DAG_STORAGE_COUNTERS")?,
    })
}

/// Decodes canonical signed DAG block RLP into compact manager graph facts.
///
/// Input:
/// - `block_rlp`: canonical eight-field signed DAG block RLP.
///
/// Output:
/// - `DagManagerBlock` containing the legacy signed block hash, pivot, tips,
///   level, and embedded VDF difficulty used by the DAG manager runtime.
///
/// Behavior:
/// - hashes the exact signed RLP bytes with legacy Keccak-256 semantics
/// - decodes pivot/tips/level through the shared typed DAG RLP codec
/// - decodes the VDF sortition payload only far enough to recover difficulty
/// - returns an error for malformed block or VDF payload bytes instead of
///   falling back to C++ parsing
pub fn dag_manager_block_from_rlp(block_rlp: &[u8]) -> Result<DagManagerBlock> {
    let block = DagBlock::try_from(DagBlockRlp::new(block_rlp))
        .context("decode canonical DAG block RLP for manager facts")?;
    let vdf_payload = decode_vdf_sortition_payload(&block.vdf)
        .context("decode DAG VDF payload for manager facts")?;
    Ok(DagManagerBlock {
        hash: keccak256(block_rlp),
        pivot: block.pivot,
        tips: block.tips,
        level: block.level,
        difficulty: u32::from(vdf_payload.difficulty),
    })
}

/// Extracts transaction hashes from a canonical DAG block payload.
///
/// Inputs:
/// - `block_rlp`: canonical eight-field DAG block bytes.
///
/// Output is the block transaction list in canonical order, preserved for
/// downstream sync and validation logic.
pub fn dag_block_transaction_hashes(block_rlp: &[u8]) -> Result<Vec<H256>> {
    let block = DagBlock::try_from(DagBlockRlp::new(block_rlp))
        .context("decode canonical DAG block RLP for transaction hash extraction")?;
    Ok(block.transactions)
}

/// Builds the legacy VDF message from canonical DAG block RLP.
///
/// `block_rlp` must be the canonical eight-field DAG block payload. The pivot
/// and transaction hashes are decoded and then encoded through
/// `construct_dag_vdf_message`.
pub fn construct_dag_vdf_message_from_block_rlp(block_rlp: &[u8]) -> Result<Vec<u8>> {
    let block = DagBlock::try_from(DagBlockRlp::new(block_rlp))
        .context("decode canonical DAG block RLP for VDF message construction")?;
    Ok(construct_dag_vdf_message(block.pivot, &block.transactions))
}
