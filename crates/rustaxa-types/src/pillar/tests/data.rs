use super::{pillar_fixture, signature};
use crate::pillar::{
    CurrentPillarBlockDataDb, PillarBlockData, PillarVote, RawPillarBlockData, ValidatorVoteCount,
    encode_optimized_pillar_votes_bundle_rlp,
};
use ethereum_types::{H160, H256};
use rlp::RlpStream;

#[test]
fn pillar_block_data_round_trips_typed_and_raw_payloads() {
    let votes = vec![
        PillarVote {
            period: 12,
            block_hash: H256::from_low_u64_be(34),
            signature: signature(0x33, 0),
        },
        PillarVote {
            period: 12,
            block_hash: H256::from_low_u64_be(34),
            signature: signature(0x44, 1),
        },
    ];
    let data = PillarBlockData {
        pillar_block: pillar_fixture(),
        pillar_votes: votes,
    };

    let encoded = data.encode_rlp().unwrap();
    let decoded = PillarBlockData::decode_rlp(&encoded).unwrap();
    let raw = RawPillarBlockData::decode_rlp(&encoded).unwrap();

    assert_eq!(decoded, data);
    assert_eq!(raw.pillar_block_rlp, data.pillar_block.encode_rlp());
    assert_eq!(
        raw.pillar_votes_bundle_rlp,
        encode_optimized_pillar_votes_bundle_rlp(&data.pillar_votes).unwrap()
    );
    assert_eq!(
        RawPillarBlockData::decode_rlp(&raw.encode_rlp().unwrap()).unwrap(),
        raw
    );
}

#[test]
fn pillar_block_data_rejects_invalid_outer_shape() {
    let mut malformed = RlpStream::new_list(1);
    malformed.append(&1u64);
    let malformed = malformed.out();

    assert!(PillarBlockData::decode_rlp(&malformed).is_err());
    assert!(RawPillarBlockData::decode_rlp(&malformed).is_err());
}

#[test]
fn current_pillar_block_data_db_round_trips() {
    let data = CurrentPillarBlockDataDb {
        pillar_block: pillar_fixture(),
        vote_counts: vec![
            ValidatorVoteCount {
                address: H160::from_low_u64_be(1),
                vote_count: 7,
            },
            ValidatorVoteCount {
                address: H160::from_low_u64_be(2),
                vote_count: 11,
            },
        ],
    };

    let decoded = CurrentPillarBlockDataDb::decode_rlp(&data.encode_rlp()).unwrap();

    assert_eq!(decoded, data);
}

#[test]
fn current_pillar_block_data_db_rejects_malformed_entries() {
    let mut malformed = RlpStream::new_list(2);
    malformed.append_raw(&pillar_fixture().encode_rlp(), 1);
    malformed.begin_list(1);
    malformed.begin_list(1);
    malformed.append(&H160::zero());

    assert!(CurrentPillarBlockDataDb::decode_rlp(&malformed.out()).is_err());
}

#[test]
fn raw_pillar_block_data_requires_complete_items() {
    for invalid in [vec![], vec![0x81], vec![0xc0, 0xc0]] {
        let raw = RawPillarBlockData {
            pillar_block_rlp: invalid,
            pillar_votes_bundle_rlp: vec![0xc0],
        };
        assert!(raw.encode_rlp().is_err());
    }
    for invalid in [&[0xc2, 0xc0, 0xc0, 0x01][..], &[0xc3, 0xc0, 0xc0, 0xb8]] {
        assert!(RawPillarBlockData::decode_rlp(invalid).is_err());
    }
}

#[test]
fn current_pillar_block_data_rejects_an_incomplete_vote_count() {
    let mut record = RlpStream::new_list(2);
    record.append_raw(&pillar_fixture().encode_rlp(), 1);
    record.append_raw(&[0xc1, 0xb8], 1);
    assert!(CurrentPillarBlockDataDb::decode_rlp(&record.out()).is_err());
}
