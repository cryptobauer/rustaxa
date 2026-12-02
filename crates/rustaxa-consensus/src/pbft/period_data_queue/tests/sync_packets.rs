//! Checks canonical PBFT sync shape, order hash, and reconstructed certificates.

use super::*;

#[test]
fn raw_pbft_sync_packet_retains_period_data_and_reconstructs_current_votes() {
    let period_data = encoded_period_data(1);
    let (bundle, canonical_vote) = signed_cert_bundle();
    let decoded =
        super::decode_pbft_sync_packet_precheck(&pbft_sync_packet(&period_data, Some(&bundle)))
            .expect("canonical raw PBFT-sync packet");

    assert_eq!(decoded.period_data.entry.period_data_rlp, period_data);
    assert!(decoded.current_cert_votes_present);
    assert_eq!(
        decoded.period_data.current_block_cert_vote_rlps,
        vec![canonical_vote]
    );
}

#[test]
fn raw_pbft_sync_packet_rejects_non_three_item_and_trailing_outer_rlp() {
    let period_data = encoded_period_data(1);
    let mut short = RlpStream::new_list(2);
    short.append(&true);
    short.append_raw(&period_data, 1);
    assert!(super::decode_pbft_sync_packet_precheck(&short.out()).is_err());

    let mut trailing = pbft_sync_packet(&period_data, None);
    trailing.push(0x80);
    assert!(super::decode_pbft_sync_packet_precheck(&trailing).is_err());
}

#[test]
fn raw_pbft_sync_packet_requires_canonical_period_one_cert_placeholder() {
    let block = signed_pbft_block(1, None, &[0; 32], None);
    let noncanonical_period_data = encoded_period_data_from_block(&block, Some(&[0xc0]), None);
    let error = match super::decode_pbft_sync_packet_precheck(&pbft_sync_packet(
        &noncanonical_period_data,
        None,
    )) {
        Ok(_) => panic!("period one must retain the canonical empty certificate placeholder"),
        Err(error) => error.to_string(),
    };

    assert!(error.contains("PBFT_SYNC_PACKET_PREVIOUS_CERT_PLACEHOLDER"));
}

#[test]
fn raw_pbft_sync_packet_exposes_order_hash_mismatch_without_mutation() {
    let period_data = encoded_period_data(1);
    let decoded = super::decode_pbft_sync_packet_precheck(&pbft_sync_packet(&period_data, None))
        .expect("strict period data still decodes before order comparison");

    assert_eq!(decoded.declared_order_hash, H256::repeat_byte(0x33));
    assert_eq!(decoded.calculated_order_hash, H256::zero());
}
