//! Decodes and validates proposed-block packets in legacy publication order.

use super::*;

const MAX_PBFT_BLOCKS_PER_BUNDLE: usize = 10;

pub(super) const MAX_PBFT_BLOCK_EXTRA_DATA_BYTES: usize = 1024;

pub(super) fn admit_pbft_blocks_bundle<E, P>(
    packet_rlp: &[u8],
    source_payload_id: u64,
    current_period: u64,
    final_chain_head: u64,
    observe: Option<&mut dyn FnMut(u64, [u8; 32])>,
    mut eligible: E,
    mut publish: P,
) -> Result<NetworkIngressDecision>
where
    E: FnMut(u64, [u8; 20]) -> Result<bool>,
    P: FnMut(PbftBlockLink, Vec<u8>) -> Result<bool>,
{
    let packet = Rlp::new(packet_rlp);
    let blocks = match packet.item_count().ok().filter(|count| *count == 1) {
        Some(_) => packet.at(0).ok().filter(Rlp::is_list),
        None => None,
    };
    let Some(blocks) = blocks else {
        return Ok(local_network_decision(
            source_payload_id,
            NETWORK_INGRESS_STATUS_PBFT_BLOCKS_BUNDLE_MALFORMED,
            ERROR_PBFT_BLOCKS_BUNDLE_MALFORMED,
        ));
    };
    let Ok(block_count) = blocks.item_count() else {
        return Ok(local_network_decision(
            source_payload_id,
            NETWORK_INGRESS_STATUS_PBFT_BLOCKS_BUNDLE_MALFORMED,
            ERROR_PBFT_BLOCKS_BUNDLE_MALFORMED,
        ));
    };
    if block_count > MAX_PBFT_BLOCKS_PER_BUNDLE {
        return Ok(local_network_decision(
            source_payload_id,
            NETWORK_INGRESS_STATUS_PBFT_BLOCKS_BUNDLE_TOO_LARGE,
            ERROR_PBFT_BLOCKS_BUNDLE_TOO_LARGE,
        ));
    }

    let mut decoded_blocks = Vec::with_capacity(block_count);
    for index in 0..block_count {
        let Ok(block) = blocks.at(index) else {
            return Ok(local_network_decision(
                source_payload_id,
                NETWORK_INGRESS_STATUS_PBFT_BLOCKS_BUNDLE_MALFORMED,
                ERROR_PBFT_BLOCKS_BUNDLE_MALFORMED,
            ));
        };
        let block_rlp = block.as_raw().to_vec();
        let Ok((link, metadata)) = decode_pbft_blocks_bundle_member(&block_rlp) else {
            return Ok(local_network_decision(
                source_payload_id,
                NETWORK_INGRESS_STATUS_PBFT_BLOCKS_BUNDLE_MALFORMED,
                ERROR_PBFT_BLOCKS_BUNDLE_MALFORMED,
            ));
        };
        decoded_blocks.push((block_rlp, link, metadata));
    }

    if let Some(observe) = observe {
        for (_, link, _) in &decoded_blocks {
            observe(link.period, link.block_hash.0);
        }
    }
    let last_relevant_period = current_period.saturating_add(5);
    let mut unique_authors = HashSet::new();
    for (block_rlp, link, metadata) in decoded_blocks {
        if link.period < current_period || link.period > last_relevant_period {
            continue;
        }
        if !unique_authors.insert((link.period, metadata.author)) {
            return Ok(local_network_decision(
                source_payload_id,
                NETWORK_INGRESS_STATUS_PBFT_BLOCKS_BUNDLE_DUPLICATE_AUTHOR,
                ERROR_PBFT_BLOCKS_BUNDLE_DUPLICATE_AUTHOR,
            ));
        }
        let eligibility_period = link.period.saturating_sub(1);
        if final_chain_head >= eligibility_period
            && !eligible(eligibility_period, metadata.author.into())?
        {
            return Ok(local_network_decision(
                source_payload_id,
                NETWORK_INGRESS_STATUS_PBFT_BLOCKS_BUNDLE_INELIGIBLE_AUTHOR,
                ERROR_PBFT_BLOCKS_BUNDLE_INELIGIBLE_AUTHOR,
            ));
        }
        publish(link, block_rlp)?;
    }
    Ok(local_network_decision(
        source_payload_id,
        NETWORK_INGRESS_STATUS_ACCEPTED,
        ERROR_NONE,
    ))
}

pub(super) fn decode_pbft_blocks_bundle_member(
    block_rlp: &[u8],
) -> Result<(PbftBlockLink, PbftBlockMetadata)> {
    let block = Rlp::new(block_rlp);
    ensure!(matches!(block.item_count()?, 8 | 9));
    let link = PbftBlockLink::try_from(SignedPbftBlockRlp::new(block_rlp))?;
    let metadata = PbftBlockMetadata::try_from(SignedPbftBlockRlp::new(block_rlp))?;
    ensure!(metadata.extra_data.len() <= MAX_PBFT_BLOCK_EXTRA_DATA_BYTES);
    let _: H256 = block.val_at(2)?;
    let _: H256 = block.val_at(3)?;

    let signature: Vec<u8> = block.val_at(block.item_count()? - 1)?;
    ensure!(signature.len() == 65 && signature[64] <= 3);

    let reward_votes = block.at(6)?;
    ensure!(reward_votes.is_list());
    let mut unique_reward_votes = HashSet::new();
    for index in 0..reward_votes.item_count()? {
        ensure!(unique_reward_votes.insert(reward_votes.val_at::<H256>(index)?));
    }

    Ok((link, metadata))
}

impl ConsensusNetworkService {
    /// Admits one latest-tarcap proposed-PBFT-block bundle directly into native state.
    ///
    /// The input is the canonical outer packet RLP. Rust decodes signed blocks,
    /// samples the native manager period once, ignores blocks outside the legacy
    /// `[period, period + 5]` window, enforces one recovered author per relevant
    /// period, queries the native FinalChain DPoS view when that view covers the
    /// prior period, and publishes accepted blocks through the native proposal
    /// owner. Publication is intentionally sequential: if a later member is
    /// malicious, earlier accepted members remain published as in the reference
    /// handler. Malformed, oversized, duplicate-author, and ineligible bundles
    /// return typed peer-fault decisions; storage and lock failures are errors.
    pub fn ingest_pbft_blocks_bundle(
        &self,
        final_chain: &FinalChain,
        packet_rlp: &[u8],
        source_payload_id: u64,
    ) -> Result<NetworkIngressDecision> {
        self.ingest_pbft_blocks_bundle_observed(final_chain, packet_rlp, source_payload_id, None)
    }

    pub(crate) fn ingest_pbft_blocks_bundle_observed(
        &self,
        final_chain: &FinalChain,
        packet_rlp: &[u8],
        source_payload_id: u64,
        observe: Option<&mut dyn FnMut(u64, [u8; 32])>,
    ) -> Result<NetworkIngressDecision> {
        let current_period = self.manager.snapshot().period;
        let final_chain_head = final_chain.last_block_number()?;
        admit_pbft_blocks_bundle(
            packet_rlp,
            source_payload_id,
            current_period,
            final_chain_head,
            observe,
            |period, author| match final_chain.pbft_dpos_eligible_vote_count(period, author) {
                Ok(Some(count)) => Ok(count > 0),
                Ok(None) => Ok(false),
                Err(error) => Err(error),
            },
            |link, block_rlp| {
                let inserted = self.proposed_blocks.push_with_storage(
                    link.period,
                    link.block_hash,
                    link.pivot_dag_block_hash,
                    block_rlp,
                )?;
                if inserted {
                    use rustaxa_types::validator_signals::{Event, record};
                    record(|| {
                        Event::new("pbft", "proposal_received")
                            .number("period", link.period)
                            .digest("candidate", link.block_hash.0)
                    });
                }
                Ok(inserted)
            },
        )
    }
}
