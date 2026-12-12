//! Checks how errors in the outer call and nested signatures affect proof classification.

use super::*;
use k256::ecdsa::signature::hazmat::PrehashSigner;

#[test]
fn recovery_accepts_compressed_metadata_and_rejects_high_recovery_bytes() {
    let key = SigningKey::from_slice(&[0x11; 32]).unwrap();
    let expected = address_from_signing_key(&key);
    let mut seen = [false; 2];
    for nonce in 0..256_u64 {
        let hash = H256::from_low_u64_be(nonce);
        let (signature, recovery) = key.sign_prehash(hash.as_bytes()).unwrap();
        let id = recovery.to_byte();
        if id > 1 {
            continue;
        }
        let mut bytes = [0_u8; SIGNATURE_SIZE];
        bytes[..64].copy_from_slice(&signature.to_bytes());
        bytes[64] = id;
        assert_eq!(recover_validator_address(&hash, &bytes), Some(expected));
        bytes[64] = id | 4;
        assert_eq!(recover_validator_address(&hash, &bytes), Some(expected));
        for invalid in [8_u8, 12, 27, 255] {
            bytes[64] = invalid;
            assert_eq!(recover_validator_address(&hash, &bytes), None);
        }
        seen[usize::from(id)] = true;
        if seen.iter().all(|found| *found) {
            break;
        }
    }
    assert_eq!(seen, [true, true]);
}

#[test]
fn recovery_accepts_high_s_alias_with_matching_parity() {
    let key = SigningKey::from_slice(&[0x11; 32]).unwrap();
    let expected = address_from_signing_key(&key);
    let order = hex_bytes("fffffffffffffffffffffffffffffffebaaedce6af48a03bbfd25e8cd0364141");
    let mut seen = [false; 2];
    for nonce in 0..256_u64 {
        let hash = H256::from_low_u64_be(nonce);
        let (signature, recovery) = key.sign_prehash(hash.as_bytes()).unwrap();
        let id = recovery.to_byte();
        if id > 1 {
            continue;
        }
        assert_eq!(signature.normalize_s(), signature);
        let mut low = [0_u8; SIGNATURE_SIZE];
        low[..64].copy_from_slice(&signature.to_bytes());
        low[64] = id;
        assert_eq!(recover_validator_address(&hash, &low), Some(expected));
        let mut high = low;
        let mut borrow = 0_i16;
        for index in (0..32).rev() {
            let difference = i16::from(order[index]) - i16::from(low[32 + index]) - borrow;
            high[32 + index] = u8::try_from(difference.rem_euclid(256)).unwrap();
            borrow = if difference < 0 { 1 } else { 0 };
        }
        assert_eq!(borrow, 0);
        high[64] = id ^ 1;
        let original = high;
        assert_eq!(recover_validator_address(&hash, &high), Some(expected));
        assert_eq!(high, original);
        high[64] |= 4;
        assert_eq!(recover_validator_address(&hash, &high), Some(expected));
        high[64] = 8;
        assert_eq!(recover_validator_address(&hash, &high), None);
        seen[usize::from(id)] = true;
        if seen.iter().all(|found| *found) {
            break;
        }
    }
    assert_eq!(seen, [true, true]);
}

#[test]
fn verifies_valid_legacy_double_voting_call_data() {
    let signing_key = SigningKey::from_slice(&[0x11; 32]).unwrap();
    let sortition_a = encode_vrf_sortition(10, 2, 4, 0x5a);
    let sortition_b = sortition_a.clone();

    let (vote_a, _) = sign_vote(
        &signing_key,
        H256::from_low_u64_be(7),
        &sortition_a,
        None,
        None,
    );
    let (vote_b, _) = sign_vote(
        &signing_key,
        H256::from_low_u64_be(8),
        &sortition_b,
        None,
        None,
    );
    let calldata = commit_double_voting_proof_call_data(&vote_a, &vote_b);

    let verified = verify_legacy_double_voting_proof_call_data(&calldata).unwrap();

    assert_eq!(verified.offender, address_from_signing_key(&signing_key));
    assert_eq!(verified.vote_a.period, 10);
    assert_eq!(verified.vote_b.round, 2);
    assert_eq!(verified.vote_a.block_hash, H256::from_low_u64_be(7));
    assert_eq!(verified.vote_b.block_hash, H256::from_low_u64_be(8));

    assert_eq!(
        verified.proof_key,
        double_voting_proof_storage_key(
            legacy_pbft_vote_hash(H256::from_low_u64_be(7), &sortition_a),
            legacy_pbft_vote_hash(H256::from_low_u64_be(8), &sortition_b),
        )
    );
}

#[test]
fn classifies_outer_nested_and_semantic_slashing_decode_failures() {
    let outer =
        verify_legacy_double_voting_proof_call_data(&[DOUBLE_VOTING_PROOF_FUNCTION.as_bytes()[0]])
            .unwrap_err();
    assert!(matches!(
        outer,
        LegacyDoubleVotingProofDecodeError::OuterAbi(_)
    ));

    let nested = commit_double_voting_proof_call_data(&[0xc1, 0x00], &[0xc1, 0x00]);
    let nested = verify_legacy_double_voting_proof_call_data(&nested).unwrap_err();
    assert!(matches!(
        nested,
        LegacyDoubleVotingProofDecodeError::NestedRlp(_)
    ));

    let signing_key = SigningKey::from_slice(&[0x12; 32]).unwrap();
    let sortition = encode_vrf_sortition(10, 2, 4, 0x5a);
    let (vote_a, _) = sign_vote(
        &signing_key,
        H256::from_low_u64_be(1),
        &sortition,
        None,
        None,
    );
    let (vote_b, _) = sign_vote(
        &signing_key,
        H256::from_low_u64_be(1),
        &sortition,
        None,
        None,
    );
    let semantic = verify_legacy_double_voting_proof_call_data(
        &commit_double_voting_proof_call_data(&vote_a, &vote_b),
    )
    .unwrap_err();
    assert!(matches!(
        semantic,
        LegacyDoubleVotingProofDecodeError::Semantic(_)
    ));
}

#[test]
fn classifies_each_nested_shape_failure_as_hard_decode_error() {
    let signing_key = SigningKey::from_slice(&[0x13; 32]).unwrap();
    let valid_sortition = encode_vrf_sortition(10, 2, 4, 0x5a);
    let (valid_vote, _) = sign_vote(
        &signing_key,
        H256::from_low_u64_be(2),
        &valid_sortition,
        None,
        None,
    );
    let valid_vote_b = sign_vote(
        &signing_key,
        H256::from_low_u64_be(3),
        &valid_sortition,
        None,
        None,
    )
    .0;
    let assert_nested = |vote_a: Vec<u8>| {
        let err = verify_legacy_double_voting_proof_call_data(
            &commit_double_voting_proof_call_data(&vote_a, &valid_vote_b),
        )
        .unwrap_err();
        assert!(matches!(
            err,
            LegacyDoubleVotingProofDecodeError::NestedRlp(_)
        ));
    };

    let mut too_few_vote = RlpStream::new_list(2);
    too_few_vote.append(&H256::from_low_u64_be(2));
    too_few_vote.append(&valid_sortition);
    assert_nested(too_few_vote.out().to_vec());

    let mut too_many_vote = RlpStream::new_list(4);
    too_many_vote.append(&H256::from_low_u64_be(2));
    too_many_vote.append(&valid_sortition);
    too_many_vote.append(&vec![0u8; SIGNATURE_SIZE]);
    too_many_vote.append(&3u64);
    assert_nested(too_many_vote.out().to_vec());

    let mut trailing_vote = valid_vote.clone();
    trailing_vote.push(0);
    assert_nested(trailing_vote);

    let append_in_declared_list = |mut encoded: Vec<u8>| {
        assert_eq!(encoded[0], 0xf8);
        encoded[1] = encoded[1].checked_add(1).unwrap();
        encoded.push(0xb8);
        encoded
    };
    assert_nested(append_in_declared_list(valid_vote.clone()));

    let mut wrong_width_signature = RlpStream::new_list(3);
    wrong_width_signature.append(&H256::from_low_u64_be(2));
    wrong_width_signature.append(&valid_sortition);
    wrong_width_signature.append(&vec![0u8; SIGNATURE_SIZE - 1]);
    assert_nested(wrong_width_signature.out().to_vec());

    for sortition in [
        {
            let mut stream = RlpStream::new_list(3);
            stream.append(&10u64);
            stream.append(&2u32);
            stream.append(&4u32);
            stream.out().to_vec()
        },
        {
            let mut stream = RlpStream::new_list(5);
            stream.append(&10u64);
            stream.append(&2u32);
            stream.append(&4u32);
            stream.append(&vec![0x5a; VRF_SORTITION_PROOF_SIZE]);
            stream.append(&0u8);
            stream.out().to_vec()
        },
        {
            let mut bytes = valid_sortition.clone();
            bytes.push(0);
            bytes
        },
        append_in_declared_list(valid_sortition.clone()),
        {
            let mut stream = RlpStream::new_list(4);
            stream.append(&10u64);
            stream.append(&2u32);
            stream.append(&4u32);
            stream.append(&vec![0x5a; VRF_SORTITION_PROOF_SIZE - 1]);
            stream.out().to_vec()
        },
    ] {
        assert_nested(
            sign_vote(
                &signing_key,
                H256::from_low_u64_be(2),
                &sortition,
                None,
                None,
            )
            .0,
        );
    }

    // Go's ABI unpacker permits offsets that alias the argument head. Those
    // aliases produce empty byte payloads here and therefore fail at the
    // nested RLP boundary, rather than being rejected as outer ABI shape.
    let mut calldata = function_selector(DOUBLE_VOTING_PROOF_FUNCTION).to_vec();
    calldata.extend_from_slice(&[0u8; WORD_SIZE * 2]);
    let err = verify_legacy_double_voting_proof_call_data(&calldata).unwrap_err();
    assert!(matches!(
        err,
        LegacyDoubleVotingProofDecodeError::NestedRlp(_)
    ));

    // An incomplete long-string prefix must be classified as malformed
    // nested RLP, not accepted as a short value or as an outer ABI error.
    assert_nested(vec![0xb8]);
    assert_nested(sign_vote(&signing_key, H256::from_low_u64_be(2), &[0xb8], None, None).0);
}
