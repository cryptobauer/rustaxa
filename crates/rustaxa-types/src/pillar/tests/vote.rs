use super::{SIGNATURE_SIZE, hex_bytes, signature, signed_pillar_vote};
use crate::pillar::{
    PillarVote, WORD_SIZE, decode_optimized_pillar_votes_bundle_rlp,
    encode_optimized_pillar_votes_bundle_rlp,
};
use ethereum_types::H256;
use rlp::RlpStream;

#[test]
fn pillar_vote_rlp_round_trips() {
    let vote = PillarVote {
        period: 12,
        block_hash: H256::from_low_u64_be(34),
        signature: signature(0x44, 1),
    };

    let decoded = PillarVote::decode_rlp(&vote.encode_rlp()).unwrap();

    assert_eq!(decoded, vote);
}

#[test]
fn pillar_vote_recovers_voter_address_from_signature() {
    let (vote, voter) = signed_pillar_vote(0x21, 12, H256::from_low_u64_be(34));

    assert_eq!(vote.recover_voter_address(), Some(voter));
    assert!(vote.verify_signature());
}

#[test]
fn pillar_vote_rejects_out_of_range_recovery_id() {
    let (mut vote, _) = signed_pillar_vote(0x22, 12, H256::from_low_u64_be(34));
    vote.signature[64] = 4;

    assert_eq!(vote.recover_voter_address(), None);
    assert!(!vote.verify_signature());
}

#[test]
fn pillar_vote_solidity_compact_signature_matches_cpp_fixtures() {
    let mut first_signature = [0u8; SIGNATURE_SIZE];
    first_signature[..WORD_SIZE].copy_from_slice(&hex_bytes(
        "68a020a209d3d56c46f38cc50a33f704f4a9a10a59377f8dd762ac66910e9b90",
    ));
    first_signature[WORD_SIZE..2 * WORD_SIZE].copy_from_slice(&hex_bytes(
        "7e865ad05c4035ab5792787d4a0297a43617ae897930a6fe4d822b8faea52064",
    ));
    let first_vote = PillarVote {
        period: 12,
        block_hash: H256::from_low_u64_be(34),
        signature: first_signature,
    };
    assert_eq!(
        &first_vote.encode_solidity(true)[2 * WORD_SIZE..],
        &hex_bytes(concat!(
            "68a020a209d3d56c46f38cc50a33f704f4a9a10a59377f8dd762ac66910e9b90",
            "7e865ad05c4035ab5792787d4a0297a43617ae897930a6fe4d822b8faea52064"
        ))
    );

    let mut second_signature = [0u8; SIGNATURE_SIZE];
    second_signature[..WORD_SIZE].copy_from_slice(&hex_bytes(
        "9328da16089fcba9bececa81663203989f2df5fe1faa6291a45381c81bd17f76",
    ));
    second_signature[WORD_SIZE..2 * WORD_SIZE].copy_from_slice(&hex_bytes(
        "139c6d6b623b42da56557e5e734a43dc83345ddfadec52cbe24d0cc64f550793",
    ));
    second_signature[64] = 1;
    let second_vote = PillarVote {
        period: 12,
        block_hash: H256::from_low_u64_be(34),
        signature: second_signature,
    };
    assert_eq!(
        &second_vote.encode_solidity(true)[2 * WORD_SIZE..],
        &hex_bytes(concat!(
            "9328da16089fcba9bececa81663203989f2df5fe1faa6291a45381c81bd17f76",
            "939c6d6b623b42da56557e5e734a43dc83345ddfadec52cbe24d0cc64f550793"
        ))
    );
    assert_eq!(
        PillarVote::decode_solidity(&second_vote.encode_solidity(true))
            .unwrap()
            .signature,
        second_signature
    );
}

#[test]
fn pillar_vote_solidity_round_trips_without_signature() {
    let vote = PillarVote {
        period: 12,
        block_hash: H256::from_low_u64_be(34),
        signature: signature(0x55, 1),
    };

    let encoded = vote.encode_solidity(false);
    let decoded = PillarVote::decode_solidity(&encoded).unwrap();

    assert_eq!(encoded.len(), 2 * WORD_SIZE);
    assert_eq!(decoded.period, vote.period);
    assert_eq!(decoded.block_hash, vote.block_hash);
    assert_eq!(decoded.signature, [0u8; SIGNATURE_SIZE]);
}

#[test]
fn optimized_pillar_votes_bundle_round_trips_shared_vote_facts() {
    let votes = vec![
        PillarVote {
            period: 12,
            block_hash: H256::from_low_u64_be(34),
            signature: signature(0x11, 0),
        },
        PillarVote {
            period: 12,
            block_hash: H256::from_low_u64_be(34),
            signature: signature(0x22, 1),
        },
    ];

    let bundle = encode_optimized_pillar_votes_bundle_rlp(&votes).unwrap();
    let decoded = decode_optimized_pillar_votes_bundle_rlp(&bundle).unwrap();

    assert_eq!(decoded, votes);
}

#[test]
fn optimized_pillar_votes_bundle_rejects_malformed_inputs() {
    assert!(encode_optimized_pillar_votes_bundle_rlp(&[]).is_err());
    assert!(
        encode_optimized_pillar_votes_bundle_rlp(&[
            PillarVote {
                period: 12,
                block_hash: H256::from_low_u64_be(34),
                signature: signature(0x11, 0),
            },
            PillarVote {
                period: 13,
                block_hash: H256::from_low_u64_be(34),
                signature: signature(0x22, 1),
            },
        ])
        .is_err()
    );

    let mut malformed = RlpStream::new_list(3);
    malformed.append(&H256::from_low_u64_be(34));
    malformed.append(&12u64);
    malformed.begin_list(1);
    malformed.append(&[0x44u8; 64].as_slice());

    assert!(decode_optimized_pillar_votes_bundle_rlp(&malformed.out()).is_err());
}

#[test]
fn pillar_vote_and_bundle_require_byte_string_signatures() {
    let vote = PillarVote {
        period: 12,
        block_hash: H256::zero(),
        signature: [0; SIGNATURE_SIZE],
    };
    let mut single = vote.encode_rlp();
    let mut bundle = encode_optimized_pillar_votes_bundle_rlp(&[vote]).unwrap();
    for bytes in [&mut single, &mut bundle] {
        let prefix = bytes.len() - SIGNATURE_SIZE - 2;
        assert_eq!(bytes[prefix], 0xb8);
        bytes[prefix] = 0xf8;
    }

    assert!(PillarVote::decode_rlp(&single).is_err());
    assert!(decode_optimized_pillar_votes_bundle_rlp(&bundle).is_err());
}

#[test]
fn optimized_bundle_rejects_an_incomplete_signature_after_a_valid_one() {
    let mut votes = RlpStream::new_list(3);
    votes.append(&H256::zero());
    votes.append(&12u64);
    votes.begin_list(2);
    votes.append(&[1u8; SIGNATURE_SIZE].as_slice());
    votes.append_raw(&[0xb8], 1);
    assert!(decode_optimized_pillar_votes_bundle_rlp(&votes.out()).is_err());
}
