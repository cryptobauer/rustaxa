use rustaxa_types::codec::rlp::pbft::SignedPbftBlockRlp;
use rustaxa_types::pbft::{PbftBlockLink, PbftBlockMetadata};

fn expected_link(hash: &str, period: u64) -> PbftBlockLink {
    PbftBlockLink {
        block_hash: hash.parse().unwrap(),
        prev_block_hash: "000000000000000000000000000000000000000000000000000000000000000a"
            .parse()
            .unwrap(),
        pivot_dag_block_hash: "000000000000000000000000000000000000000000000000000000000000000b"
            .parse()
            .unwrap(),
        period,
    }
}

#[test]
fn valid_eight_and_nine_field_blocks_match_known_fields() {
    let cases = [
        (
            include_bytes!("../fixtures/pbft_block/signed-eight.rlp").as_slice(),
            "1fdbfae90818598df511e2cde5a726a5fb1a88512613aa27ff687d3250e82fac",
            "58da990a8f4a3a6ca7cb6315d68a140105917352",
            7,
            11,
            &[][..],
        ),
        (
            include_bytes!("../fixtures/pbft_block/signed-nine-extra.rlp").as_slice(),
            "ca05603c0452aecbffe9617088b15fae702fb5d36720afc028d96a3f09aeee78",
            "4a62316623ad457f02cdc5d997ded67a383ec569",
            42,
            12345,
            &[0xc2, 1, 2][..],
        ),
    ];
    for (bytes, hash, author, period, timestamp, extra_data) in cases {
        let signed = SignedPbftBlockRlp::new(bytes);
        assert_eq!(
            PbftBlockLink::try_from(signed).unwrap(),
            expected_link(hash, period)
        );
        assert_eq!(
            PbftBlockMetadata::try_from(signed).unwrap(),
            PbftBlockMetadata {
                author: author.parse().unwrap(),
                period,
                timestamp,
                extra_data: extra_data.to_vec(),
            }
        );
    }
}

#[test]
fn both_conversions_reject_extra_fields_and_trailing_bytes() {
    let cases = [
        (
            include_bytes!("../fixtures/pbft_block/ten-fields.rlp").as_slice(),
            "invalid signed PBFT block RLP: expected 8 or 9 fields, got 10",
        ),
        (
            include_bytes!("../fixtures/pbft_block/trailing-byte.rlp").as_slice(),
            "RlpIsTooBig",
        ),
    ];
    for (bytes, error) in cases {
        let signed = SignedPbftBlockRlp::new(bytes);
        assert_eq!(
            PbftBlockLink::try_from(signed).unwrap_err().to_string(),
            error
        );
        assert_eq!(
            PbftBlockMetadata::try_from(signed).unwrap_err().to_string(),
            error
        );
    }
}

#[test]
fn link_accepts_short_signature_that_metadata_rejects() {
    let signed =
        SignedPbftBlockRlp::new(include_bytes!("../fixtures/pbft_block/short-signature.rlp"));
    assert_eq!(
        PbftBlockLink::try_from(signed).unwrap(),
        expected_link(
            "12c1d62329c41172f44cf9326b4cff6c3c1d043ba4701eab95fb6ce4d6c76f85",
            7,
        )
    );
    assert_eq!(
        PbftBlockMetadata::try_from(signed).unwrap_err().to_string(),
        "could not recover PBFT block proposer"
    );
}
