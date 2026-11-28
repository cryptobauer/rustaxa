//! Read and persist pillar blocks and votes.

use super::*;

/// Persists the current pillar block sidecar data through Rust storage.
///
/// Inputs:
/// - `storage`: native Rust storage handle.
/// - `data_rlp`: legacy-compatible `CurrentPillarBlockDataDb` RLP bytes
///   produced by the current C++ materialization boundary.
///
/// Outputs:
/// - Writes the current-pillar singleton row.
///
/// Invariants and edge behavior:
/// - This helper owns only the durable storage row. C++ still owns
///   `PillarBlock` materialization and live manager mirrors for now.
/// - Empty payloads are rejected to avoid replacing a live current-pillar row
///   with an undecodable value.
pub fn save_current_pillar_block_data_storage(storage: &Storage, data_rlp: &[u8]) -> Result<()> {
    ensure!(
        !data_rlp.is_empty(),
        "PILLAR_CURRENT_BLOCK_DATA_EMPTY_PAYLOAD"
    );
    storage
        .pillar()
        .write_current_data(data_rlp)
        .context("PILLAR_CURRENT_BLOCK_DATA_WRITE")
}

/// Persists the local node's own pillar-block vote through Rust storage.
///
/// Inputs:
/// - `storage`: native Rust storage handle.
/// - `vote_rlp`: legacy-compatible `PillarVote` RLP bytes.
///
/// Outputs:
/// - Writes the current own-pillar-vote singleton row.
///
/// Invariants and edge behavior:
/// - Vote signing, validation, gossip, and live vote aggregation remain C++
///   executor boundaries for this slice.
/// - Empty payloads are rejected because the row is later decoded as a concrete
///   `PillarVote`.
pub fn save_own_pillar_block_vote_storage(storage: &Storage, vote_rlp: &[u8]) -> Result<()> {
    ensure!(!vote_rlp.is_empty(), "PILLAR_OWN_VOTE_EMPTY_PAYLOAD");
    storage
        .pillar()
        .write_own_vote(vote_rlp)
        .context("PILLAR_OWN_VOTE_WRITE")
}

/// Persists one finalized pillar block through Rust storage.
///
/// Inputs:
/// - `storage`: native Rust storage handle.
/// - `period`: pillar block period used as the storage key.
/// - `pillar_block_rlp`: canonical pillar-block RLP bytes from the C++
///   materialized block.
///
/// Outputs:
/// - Writes the finalized pillar-block row for `period`.
///
/// Invariants and edge behavior:
/// - This helper owns only finalized pillar-block persistence. The native
///   pillar services own vote lookup and current/finalized state; application
///   observers own post-ack event delivery.
/// - Empty block payloads are rejected to avoid creating an undecodable pillar
///   block record.
pub fn save_finalized_pillar_block_storage(
    storage: &Storage,
    period: u64,
    pillar_block_rlp: &[u8],
) -> Result<()> {
    ensure!(
        !pillar_block_rlp.is_empty(),
        "PILLAR_FINALIZED_BLOCK_EMPTY_PAYLOAD"
    );
    storage
        .pillar()
        .write(period, pillar_block_rlp)
        .context("PILLAR_FINALIZED_BLOCK_WRITE")
}

/// Loads the local node's own pillar-block vote bytes through Rust storage.
///
/// Inputs:
/// - `storage`: native Rust storage handle.
///
/// Outputs:
/// - Returns legacy-compatible `PillarVote` RLP bytes, or an empty vector when
///   no own vote is stored.
///
/// Invariants and edge behavior:
/// - This helper owns only the storage read. Native pillar services decode and
///   validate the canonical vote bytes.
pub fn load_own_pillar_block_vote_storage(storage: &Storage) -> Result<Vec<u8>> {
    Ok(storage
        .pillar()
        .own_vote_rlp()
        .context("PILLAR_OWN_VOTE_READ")?
        .unwrap_or_default())
}

/// Loads current pillar-block sidecar bytes through Rust storage.
///
/// Inputs:
/// - `storage`: native Rust storage handle.
///
/// Outputs:
/// - Returns legacy-compatible `CurrentPillarBlockDataDb` RLP bytes, or an
///   empty vector when no current pillar block is stored.
///
/// Invariants and edge behavior:
/// - This helper owns only the durable storage read. C++ still decodes the
///   sidecar and updates live manager mirrors in this slice.
pub fn load_current_pillar_block_data_storage(storage: &Storage) -> Result<Vec<u8>> {
    Ok(storage
        .pillar()
        .current_data_rlp()
        .context("PILLAR_CURRENT_BLOCK_DATA_READ")?
        .unwrap_or_default())
}

/// Loads the latest finalized pillar-block bytes through Rust storage.
///
/// Inputs:
/// - `storage`: native Rust storage handle.
///
/// Outputs:
/// - Returns the newest stored pillar-block RLP bytes, or an empty vector when
///   no finalized pillar block is stored.
///
/// Invariants and edge behavior:
/// - This helper owns storage lookup ordering through `rustaxa-storage`.
/// - C++ still decodes the returned bytes into a `PillarBlock` object.
pub fn load_latest_pillar_block_storage(storage: &Storage) -> Result<Vec<u8>> {
    Ok(storage
        .pillar()
        .latest_rlp()
        .context("PILLAR_LATEST_BLOCK_READ")?
        .unwrap_or_default())
}

/// Loads finalized period-data bytes used for pillar-vote recovery.
///
/// Inputs:
/// - `storage`: native Rust storage handle.
/// - `period`: finalized PBFT period whose period-data row may contain pillar
///   votes for the previous pillar block.
///
/// Outputs:
/// - Returns raw period-data RLP bytes, or an empty vector when no row exists.
///
/// Invariants and edge behavior:
/// - This helper intentionally returns raw period data because period-data
///   decoding is still shared with other consensus paths in C++ for this slice.
pub fn load_pillar_period_data_storage(storage: &Storage, period: u64) -> Result<Vec<u8>> {
    storage
        .period()
        .data_raw(period)
        .context("PILLAR_PERIOD_DATA_READ")
}
