//! Reads finalized pillar blocks and decodes their vote bundles.

use super::*;

impl ConsensusQueryApi {
    /// Returns stored pillar block data for a finalized pillar period.
    ///
    /// Missing pillar block bytes, missing following period data, or an empty
    /// pillar-vote bundle return `None`. Malformed pillar block or
    /// vote bytes are returned as errors so public adapters can preserve their
    /// existing invalid-params behavior.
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
    if period_rlp.item_count()? <= PILLAR_VOTES_POS_IN_PERIOD_DATA {
        return Ok(None);
    }
    let votes = period_rlp
        .at(PILLAR_VOTES_POS_IN_PERIOD_DATA)
        .context("CONSENSUS_QUERY_PILLAR_VOTES")?;
    if votes.item_count()? == 0 {
        return Ok(None);
    }

    let block_data_rlp = RawPillarBlockData {
        pillar_block_rlp,
        pillar_votes_bundle_rlp: votes.as_raw().to_vec(),
    }
    .encode_rlp()
    .context("CONSENSUS_QUERY_PILLAR_BLOCK_DATA_RLP")?;
    let block_data = PillarBlockData::decode_rlp(&block_data_rlp)
        .context("CONSENSUS_QUERY_PILLAR_BLOCK_DATA_DECODE")?;

    Ok(Some(block_data))
}
