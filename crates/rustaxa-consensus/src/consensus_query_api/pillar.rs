//! Reads finalized pillar blocks and decodes their vote bundles.

use super::*;
use crate::rlp_validation::{ensure_exact_list_items, ensure_single_rlp_value};

impl ConsensusQueryApi {
    /// Returns stored pillar block data for a finalized pillar period.
    ///
    /// Returns `None` if the block, next period, or vote bundle is absent.
    /// A stored three-field vote bundle with zero signatures returns the block
    /// and an empty vote list. Malformed block or vote data returns an error.
    pub fn pillar_block_data_by_period(&self, period: u64) -> Result<Option<PillarBlockData>> {
        finalized_pillar_data(&self.storage, period)
    }
}

pub(crate) fn finalized_pillar_data(
    storage: &Storage,
    period: u64,
) -> Result<Option<PillarBlockData>> {
    let Some(pillar_block_rlp) = storage.pillar().rlp(period)? else {
        return Ok(None);
    };
    let votes_period = period
        .checked_add(1)
        .context("CONSENSUS_QUERY_PILLAR_VOTES_PERIOD_OVERFLOW")?;
    let period_data = storage
        .period()
        .data_raw(votes_period)
        .context("CONSENSUS_QUERY_PILLAR_PERIOD_DATA")?;
    if period_data.is_empty() {
        return Ok(None);
    }

    let period_rlp = Rlp::new(&period_data);
    let field = "CONSENSUS_QUERY_PILLAR_PERIOD_DATA";
    ensure_single_rlp_value(&period_rlp, &period_data, field)?;
    let field_count = period_rlp.item_count()?;
    ensure_exact_list_items(&period_rlp, field_count, field)?;
    if field_count <= PILLAR_VOTES_POS_IN_PERIOD_DATA {
        return Ok(None);
    }
    let votes = period_rlp
        .at(PILLAR_VOTES_POS_IN_PERIOD_DATA)
        .context("CONSENSUS_QUERY_PILLAR_VOTES")?;
    if votes.is_list() && votes.is_empty() {
        return Ok(None);
    }

    let block_data = PillarBlockData::decode_rlp_parts(&pillar_block_rlp, votes.as_raw())
        .context("CONSENSUS_QUERY_PILLAR_BLOCK_DATA_DECODE")?;

    Ok(Some(block_data))
}
