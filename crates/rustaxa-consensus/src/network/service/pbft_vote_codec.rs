//! Decodes individual and optimized PBFT vote bundles and encodes exact egress packets.

use super::*;

pub(super) struct DecodedPbftVotePacket<V = Vec<u8>> {
    pub(super) vote_rlp: V,
    pub(super) pbft_block_rlp: Option<Vec<u8>>,
    pub(super) peer_pbft_chain_size: Option<u64>,
}

pub(super) fn decode_pbft_vote_packet(packet_rlp: &[u8]) -> Result<DecodedPbftVotePacket> {
    let decoded = decode_pbft_vote_packet_borrowed(packet_rlp)?;
    Ok(DecodedPbftVotePacket {
        vote_rlp: decoded.vote_rlp.to_vec(),
        pbft_block_rlp: decoded.pbft_block_rlp,
        peer_pbft_chain_size: decoded.peer_pbft_chain_size,
    })
}

pub(super) fn decode_pbft_vote_packet_borrowed(
    packet_rlp: &[u8],
) -> Result<DecodedPbftVotePacket<&[u8]>> {
    let packet = Rlp::new(packet_rlp);
    ensure!(
        packet.item_count()? == 2,
        "NETWORK_PBFT_VOTE_PACKET_MALFORMED"
    );
    let vote_rlp = packet.at(0)?.as_raw();
    let optional = packet.at(1)?;
    if optional.is_empty() {
        return Ok(DecodedPbftVotePacket {
            vote_rlp,
            pbft_block_rlp: None,
            peer_pbft_chain_size: None,
        });
    }
    ensure!(
        optional.item_count()? == 2,
        "NETWORK_PBFT_VOTE_PACKET_OPTIONAL_DATA_MALFORMED"
    );
    Ok(DecodedPbftVotePacket {
        vote_rlp,
        pbft_block_rlp: Some(optional.at(0)?.as_raw().to_vec()),
        peer_pbft_chain_size: Some(optional.val_at(1)?),
    })
}

pub(super) fn decode_pbft_votes_bundle_packet(packet_rlp: &[u8]) -> Result<Vec<Vec<u8>>> {
    Ok(
        decode_pbft_votes_bundle_packet_with_limit(packet_rlp, MAX_VOTES_PER_BUNDLE_PACKET)?
            .vote_rlps,
    )
}

pub(super) struct DecodedVoteBundle {
    pub(super) block_hash: H256,
    pub(super) period: u64,
    pub(super) round: u64,
    pub(super) step: u64,
    pub(super) vote_rlps: Vec<Vec<u8>>,
}

pub(super) fn decode_pbft_votes_bundle_packet_with_limit(
    packet_rlp: &[u8],
    maximum_votes: usize,
) -> Result<DecodedVoteBundle> {
    let bundle_rlp = decode_single_wrapped_packet(packet_rlp)
        .context("NETWORK_PBFT_VOTES_BUNDLE_PACKET_MALFORMED")?;
    let bundle = Rlp::new(&bundle_rlp);
    ensure!(
        bundle.item_count()? == 5,
        "NETWORK_PBFT_VOTES_BUNDLE_PACKET_MALFORMED"
    );
    let block_hash: H256 = bundle.val_at(0)?;
    let period: u64 = bundle.val_at(1)?;
    let round: u64 = bundle.val_at(2)?;
    let step: u64 = bundle.val_at(3)?;
    let votes = bundle.at(4)?;
    ensure!(
        votes.is_list(),
        "NETWORK_PBFT_VOTES_BUNDLE_PACKET_MALFORMED"
    );
    let vote_count = votes.item_count()?;
    ensure!(
        vote_count > 0 && vote_count <= maximum_votes,
        "NETWORK_PBFT_VOTES_BUNDLE_PACKET_SIZE_INVALID"
    );

    let vote_rlps = (0..vote_count)
        .map(|index| {
            let optimized = votes.at(index)?;
            ensure!(
                optimized.item_count()? == 2,
                "NETWORK_PBFT_VOTES_BUNDLE_MEMBER_MALFORMED"
            );
            let proof = optimized.at(0)?.data()?;
            let signature = optimized.at(1)?.data()?;
            let mut sortition = RlpStream::new_list(4);
            sortition.append(&period);
            sortition.append(&round);
            sortition.append(&step);
            sortition.append(&proof);
            let sortition_rlp = sortition.out();

            let mut vote = RlpStream::new_list(3);
            vote.append(&block_hash);
            vote.append(&sortition_rlp.as_ref());
            vote.append(&signature);
            Ok(vote.out().to_vec())
        })
        .collect::<Result<_>>()?;
    Ok(DecodedVoteBundle {
        block_hash,
        period,
        round,
        step,
        vote_rlps,
    })
}

pub(super) fn encode_pbft_vote_egress_packet(
    vote_rlp: &[u8],
    block_rlp: Option<&[u8]>,
    finalized_period: u64,
) -> Vec<u8> {
    let mut packet = RlpStream::new_list(2);
    packet.append_raw(vote_rlp, 1);
    if let Some(block_rlp) = block_rlp {
        packet.begin_list(2);
        packet.append_raw(block_rlp, 1);
        packet.append(&finalized_period);
    } else {
        packet.append(&0_u64);
    }
    packet.out().to_vec()
}
