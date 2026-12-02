//! Checks canonical vote and optimized bundle packet encoding.

use super::*;

#[test]
fn canonical_vote_packet_decoder_preserves_vote_and_optional_chain_facts() {
    let vote = canonical_bundle_vote(0x31);
    let mut packet = RlpStream::new_list(2);
    packet.append_raw(&vote.vote_rlp, 1);
    packet.append(&0_u8);
    let decoded = decode_pbft_vote_packet(&packet.out()).unwrap();
    assert_eq!(decoded.vote_rlp, vote.vote_rlp);
    assert!(decoded.pbft_block_rlp.is_none());
    assert_eq!(decoded.peer_pbft_chain_size, None);

    let block = signed_pbft_block(0x32, 10, 100);
    let mut optional = RlpStream::new_list(2);
    optional.append_raw(&block, 1);
    optional.append(&44_u64);
    let mut packet = RlpStream::new_list(2);
    packet.append_raw(&vote.vote_rlp, 1);
    packet.append_raw(&optional.out(), 1);
    let decoded = decode_pbft_vote_packet(&packet.out()).unwrap();
    assert_eq!(decoded.pbft_block_rlp, Some(block));
    assert_eq!(decoded.peer_pbft_chain_size, Some(44));
}

#[test]
fn canonical_optimized_vote_packet_decoder_reconstructs_signed_votes() {
    let vote = canonical_bundle_vote(0x33);
    let inspected = inspect_canonical_pbft_vote(&vote.vote_rlp).unwrap();
    let optimized = build_optimized_pbft_vote_bundle(
        std::slice::from_ref(&vote),
        inspected.block_hash,
        inspected.period,
        inspected.round,
        inspected.step,
    )
    .unwrap();
    let mut packet = RlpStream::new_list(1);
    packet.append_raw(&optimized.bundle_rlp, 1);

    let decoded = decode_pbft_votes_bundle_packet(&packet.out()).unwrap();
    assert_eq!(decoded, vec![vote.vote_rlp]);
    assert!(decode_pbft_votes_bundle_packet(&[0xc0]).is_err());
}

#[test]
fn canonical_optimized_pillar_packet_wrapper_decodes_without_cpp_objects() {
    let votes = vec![
        signed_pillar_vote(0x34, 20, 8),
        signed_pillar_vote(0x35, 20, 8),
    ];
    let optimized = encode_optimized_pillar_votes_bundle_rlp(&votes).unwrap();
    let mut packet = RlpStream::new_list(1);
    packet.append_raw(&optimized, 1);
    let inner = decode_single_wrapped_packet(&packet.out()).unwrap();
    assert_eq!(
        decode_optimized_pillar_votes_bundle_rlp(&inner).unwrap(),
        votes
    );
}
