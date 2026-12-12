//! Read and persist pillar blocks and votes.

use super::*;

/// Replaces the current pillar block data. Empty bytes are invalid because readers use them
/// to indicate an absent row.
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

/// Stores the local pillar vote. Empty bytes would be indistinguishable from a missing
/// vote.
pub fn save_own_pillar_block_vote_storage(storage: &Storage, vote_rlp: &[u8]) -> Result<()> {
    ensure!(!vote_rlp.is_empty(), "PILLAR_OWN_VOTE_EMPTY_PAYLOAD");
    storage
        .pillar()
        .write_own_vote(vote_rlp)
        .context("PILLAR_OWN_VOTE_WRITE")
}

/// Stores the encoded finalized pillar block under its period. The caller updates live
/// state separately.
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

/// Returns the encoded local pillar vote or an empty vector when absent.
pub fn load_own_pillar_block_vote_storage(storage: &Storage) -> Result<Vec<u8>> {
    Ok(storage
        .pillar()
        .own_vote_rlp()
        .context("PILLAR_OWN_VOTE_READ")?
        .unwrap_or_default())
}

/// Returns the encoded current pillar block data or an empty vector when absent.
pub fn load_current_pillar_block_data_storage(storage: &Storage) -> Result<Vec<u8>> {
    Ok(storage
        .pillar()
        .current_data_rlp()
        .context("PILLAR_CURRENT_BLOCK_DATA_READ")?
        .unwrap_or_default())
}

/// Returns the latest finalized pillar block bytes or an empty vector when absent.
pub fn load_latest_pillar_block_storage(storage: &Storage) -> Result<Vec<u8>> {
    Ok(storage
        .pillar()
        .latest_rlp()
        .context("PILLAR_LATEST_BLOCK_READ")?
        .unwrap_or_default())
}

/// Returns the period data that can contain votes for the preceding pillar block. An absent
/// row gives an empty vector.
pub fn load_pillar_period_data_storage(storage: &Storage, period: u64) -> Result<Vec<u8>> {
    storage
        .period()
        .data_raw(period)
        .context("PILLAR_PERIOD_DATA_READ")
}
