use super::{h256_hex, hex_bytes, pillar_fixture};
use crate::pillar::WORD_SIZE;
use crate::pillar::block::{PillarBlock, ValidatorVoteCountChange};
use ethereum_types::{H160, H256, U256};
use proptest::prelude::*;
use rlp::{Rlp, RlpStream};

#[test]
fn pillar_block_solidity_encoding_matches_cpp_fixture() {
    let expected = hex_bytes(concat!(
        "0000000000000000000000000000000000000000000000000000000000000020",
        "000000000000000000000000000000000000000000000000000000000000000b",
        "0000000000000000000000000000000000000000000000000000000000000016",
        "0000000000000000000000000000000000000000000000000000000000000021",
        "000000000000000000000000000000000000000000000000000000000000002c",
        "0000000000000000000000000000000000000000000000000000000000000037",
        "00000000000000000000000000000000000000000000000000000000000000c0",
        "0000000000000000000000000000000000000000000000000000000000000005",
        "0000000000000000000000000000000000000000000000000000000000000001",
        "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
        "0000000000000000000000000000000000000000000000000000000000000002",
        "0000000000000000000000000000000000000000000000000000000000000002",
        "0000000000000000000000000000000000000000000000000000000000000003",
        "fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffd",
        "0000000000000000000000000000000000000000000000000000000000000004",
        "0000000000000000000000000000000000000000000000000000000000000004",
        "0000000000000000000000000000000000000000000000000000000000000005",
        "fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffb"
    ));

    assert_eq!(pillar_fixture().encode_solidity(), expected);
}

#[test]
fn pillar_block_preserves_full_u256_epoch_across_canonical_codecs() {
    let mut block = pillar_fixture();
    block.epoch = U256::from_big_endian(&[0xab; 32]);

    let rlp = block.encode_rlp();
    assert_eq!(PillarBlock::decode_rlp(&rlp).unwrap(), block);

    let solidity = block.encode_solidity();
    assert_eq!(&solidity[5 * WORD_SIZE..6 * WORD_SIZE], &[0xab; 32]);
    assert_eq!(PillarBlock::decode_solidity(&solidity).unwrap(), block);
}

#[test]
fn pillar_block_hash_matches_cpp_solidity_hash_definition() {
    assert_eq!(
        pillar_fixture().hash(),
        h256_hex("d683e69bd0a4b315549bcc3d171b4ab25c277774131c4a37b8ae5815b9cd87b4")
    );
}

#[test]
fn validator_vote_count_change_rlp_matches_signed_list_encoding() {
    let change = ValidatorVoteCountChange {
        address: H160::from_low_u64_be(9),
        vote_count_change: -123,
    };

    let expected = hex_bytes("d7940000000000000000000000000000000000000009c17b");
    assert_eq!(change.encode_rlp(), expected);
    assert_eq!(
        ValidatorVoteCountChange::decode_rlp(&expected).unwrap(),
        change
    );
}

#[test]
fn validator_vote_count_change_rlp_checks_signed_limits() {
    let examples = [
        (
            "db940000000000000000000000000000000000000009c58480000000",
            i32::MIN,
        ),
        ("d7940000000000000000000000000000000000000009c101", -1),
        ("d694000000000000000000000000000000000000000980", 0),
        (
            "da940000000000000000000000000000000000000009847fffffff",
            i32::MAX,
        ),
    ];
    for (encoded, delta) in examples {
        let expected = hex_bytes(encoded);
        let change = ValidatorVoteCountChange {
            address: H160::from_low_u64_be(9),
            vote_count_change: delta,
        };
        assert_eq!(change.encode_rlp(), expected);
        assert_eq!(
            ValidatorVoteCountChange::decode_rlp(&expected).unwrap(),
            change
        );
    }

    let cases = [
        (
            "db940000000000000000000000000000000000000009c58480000001",
            "negative signed RLP integer is outside int32 range",
        ),
        (
            "da9400000000000000000000000000000000000000098480000000",
            "positive signed RLP integer is outside int32 range",
        ),
    ];
    for (encoded, message) in cases {
        let error = ValidatorVoteCountChange::decode_rlp(&hex_bytes(encoded)).unwrap_err();
        assert_eq!(error.to_string(), message);
    }
}

fn pillar_block_strategy() -> impl Strategy<Value = PillarBlock> {
    (
        any::<u64>(),
        any::<[[u8; 32]; 3]>(),
        any::<[u8; 32]>(),
        prop::collection::vec((any::<[u8; 20]>(), any::<i32>()), 0..=16),
    )
        .prop_map(
            |(period, [state_root, previous_hash, bridge_root], epoch, changes)| PillarBlock {
                period,
                state_root: H256::from(state_root),
                previous_pillar_block_hash: H256::from(previous_hash),
                bridge_root: H256::from(bridge_root),
                epoch: U256::from_big_endian(&epoch),
                validator_vote_count_changes: changes
                    .into_iter()
                    .map(|(address, delta)| ValidatorVoteCountChange {
                        address: H160::from(address),
                        vote_count_change: delta,
                    })
                    .collect(),
            },
        )
}

#[test]
fn pillar_block_codecs_preserve_empty_singleton_and_unsorted_votes() {
    let change = |address, vote_count_change| ValidatorVoteCountChange {
        address: H160::from_low_u64_be(address),
        vote_count_change,
    };
    let mut block = pillar_fixture();
    for changes in [
        vec![],
        vec![change(9, 1)],
        vec![change(9, -1), change(2, i32::MAX), change(5, i32::MIN)],
    ] {
        block.validator_vote_count_changes = changes;
        assert_eq!(PillarBlock::decode_rlp(&block.encode_rlp()).unwrap(), block);
        assert_eq!(
            PillarBlock::decode_solidity(&block.encode_solidity()).unwrap(),
            block
        );
    }
}

#[test]
fn pillar_block_rlp_fields_match_cpp_order() {
    let block = pillar_fixture();
    let encoded = block.encode_rlp();
    let fields = Rlp::new(&encoded);

    // Keep these positions in the order declared by the C++ RLP_FIELDS_DEFINE.
    assert_eq!(fields.item_count().unwrap(), 6);
    assert_eq!(fields.val_at::<u64>(0).unwrap(), block.period);
    assert_eq!(fields.val_at::<H256>(1).unwrap(), block.state_root);
    assert_eq!(
        fields.val_at::<H256>(2).unwrap(),
        block.previous_pillar_block_hash
    );
    assert_eq!(fields.val_at::<H256>(3).unwrap(), block.bridge_root);
    assert_eq!(fields.val_at::<U256>(4).unwrap(), block.epoch);
    let votes = fields.at(5).unwrap();
    assert_eq!(
        votes.item_count().unwrap(),
        block.validator_vote_count_changes.len()
    );
    for (position, change) in block.validator_vote_count_changes.iter().enumerate() {
        assert_eq!(votes.at(position).unwrap().as_raw(), change.encode_rlp());
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn pillar_block_rlp_round_trips_generated_blocks(block in pillar_block_strategy()) {
        let encoded = block.encode_rlp();
        let decoded = PillarBlock::decode_rlp(&encoded).unwrap();
        prop_assert_eq!(&decoded, &block);
        prop_assert_eq!(decoded.encode_rlp(), encoded);
    }

    #[test]
    fn pillar_block_solidity_round_trips_generated_blocks(block in pillar_block_strategy()) {
        let encoded = block.encode_solidity();
        let decoded = PillarBlock::decode_solidity(&encoded).unwrap();
        prop_assert_eq!(&decoded, &block);
        prop_assert_eq!(decoded.encode_solidity(), encoded);
    }

    #[test]
    fn pillar_vote_delta_prop_round_trips(address in any::<[u8; 20]>(), delta in any::<i32>()) {
        let change = ValidatorVoteCountChange {
            address: H160::from(address),
            vote_count_change: delta,
        };

        let decoded = ValidatorVoteCountChange::decode_rlp(&change.encode_rlp());
        prop_assert_eq!(decoded.map_err(|error| error.to_string()), Ok(change));
    }

    #[test]
    fn pillar_vote_delta_prop_rejects_out_of_range_magnitudes(
        positive in (u64::from(i32::MAX.unsigned_abs()) + 1)..=u64::from(u32::MAX),
        negative in (u64::from(i32::MIN.unsigned_abs()) + 1)..=u64::from(u32::MAX),
    ) {
        let cases = [
            (false, positive, "positive signed RLP integer is outside int32 range"),
            (true, negative, "negative signed RLP integer is outside int32 range"),
        ];
        for (is_negative, magnitude, message) in cases {
            let mut stream = RlpStream::new_list(2);
            stream.append(&H160::zero());
            if is_negative {
                stream.begin_list(1);
            }
            stream.append(&magnitude);

            let decoded = ValidatorVoteCountChange::decode_rlp(&stream.out());
            prop_assert_eq!(decoded.map_err(|error| error.to_string()), Err(message.to_owned()));
        }
    }
}

#[test]
fn validator_vote_count_change_rlp_rejects_shape_mismatch() {
    let mut malformed = RlpStream::new_list(1);
    malformed.append(&H160::zero());

    assert!(ValidatorVoteCountChange::decode_rlp(&malformed.out()).is_err());
}

#[test]
fn pillar_block_rlp_round_trips_with_mixed_deltas() {
    let block = pillar_fixture();

    let decoded = PillarBlock::decode_rlp(&block.encode_rlp()).unwrap();

    assert_eq!(decoded, block);
}

#[test]
fn pillar_block_solidity_round_trips_and_rejects_bad_layout() {
    let block = pillar_fixture();

    let decoded = PillarBlock::decode_solidity(&block.encode_solidity()).unwrap();

    assert_eq!(decoded, block);

    let mut bad_offset = block.encode_solidity();
    bad_offset[(6 * WORD_SIZE) + WORD_SIZE - 1] = 0xbf;
    assert!(PillarBlock::decode_solidity(&bad_offset).is_err());

    let mut bad_sign_extension = block.encode_solidity();
    bad_sign_extension[9 * WORD_SIZE] = 0;
    assert!(PillarBlock::decode_solidity(&bad_sign_extension).is_err());

    assert!(PillarBlock::decode_solidity(&block.encode_solidity()[..13]).is_err());
}
