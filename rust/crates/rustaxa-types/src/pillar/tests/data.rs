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
