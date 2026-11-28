//! Reads finalized pillar blocks and decodes their vote bundles.

use super::*;

impl ConsensusQueryApi {
    /// Returns stored pillar block data for a finalized pillar period.
    ///
    /// Missing pillar block bytes, missing following period data, or an empty
    /// pillar-vote bundle return `found == false`. Malformed pillar block or
    /// vote bytes are returned as errors so public adapters can preserve their
    /// existing invalid-params behavior.
    pub fn pillar_block_data_by_period(&self, period: u64) -> Result<PillarBlockDataView> {
        let Some(data) = finalized_pillar_data(&self.storage, period)? else {
            return Ok(PillarBlockDataView::default());
        };
        Ok(pillar_block_data_view(data))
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

fn pillar_block_data_view(block_data: PillarBlockData) -> PillarBlockDataView {
    let block_hash = block_data.pillar_block.hash();
    PillarBlockDataView {
        found: true,
        pbft_period: block_data.pillar_block.period,
        state_root: block_data.pillar_block.state_root.into(),
        previous_pillar_block_hash: block_data.pillar_block.previous_pillar_block_hash.into(),
        bridge_root: block_data.pillar_block.bridge_root.into(),
        epoch: block_data.pillar_block.epoch.to_big_endian(),
        validator_vote_count_changes: block_data
            .pillar_block
            .validator_vote_count_changes
            .into_iter()
            .map(|change| PillarBlockViewVoteCountChange {
                address: change.address.into(),
                vote_count_change: change.vote_count_change,
            })
            .collect(),
        block_hash: block_hash.into(),
        signatures: block_data
            .pillar_votes
            .into_iter()
            .map(|vote| {
                let (r, vs) = vote.compact_signature_words();
                PillarBlockViewSignature { r, vs }
            })
            .collect(),
    }
}
