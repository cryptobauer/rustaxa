//! Checks signer recovery and the difference between strict and historical VRF checks.

use super::*;
use k256::ecdsa::signature::hazmat::PrehashSigner;

fn signed_pbft_vote(
    signing_key: &SigningKey,
    block_hash: H256,
    period: u64,
    round: u64,
    step: u64,
    vrf_secret: &[u8; 64],
) -> Vec<u8> {
    let vrf_message = legacy_vrf_message_rlp(period, round, step);
    let proof = vrf::prove(vrf_secret, &vrf_message).unwrap();
    signed_pbft_vote_with_proof(signing_key, block_hash, period, round, step, proof)
}

fn signed_pbft_vote_with_proof(
    signing_key: &SigningKey,
    block_hash: H256,
    period: u64,
    round: u64,
    step: u64,
    proof: [u8; VRF_PROOF_BYTES],
) -> Vec<u8> {
    let mut sortition = RlpStream::new_list(4);
    sortition.append(&period);
    sortition.append(&round);
    sortition.append(&step);
    sortition.append(&proof.to_vec());
    let sortition_rlp = sortition.out().to_vec();
    let signing_hash = legacy_pbft_vote_signing_hash(block_hash, &sortition_rlp);
    let (signature, recovery_id) = signing_key.sign_prehash(signing_hash.as_bytes()).unwrap();
    let mut signature_bytes = signature.to_bytes().to_vec();
    signature_bytes.push(recovery_id.to_byte());

    let mut vote = RlpStream::new_list(3);
    vote.append(&block_hash);
    vote.append(&sortition_rlp);
    vote.append(&signature_bytes);
    vote.out().to_vec()
}

#[test]
fn inspects_canonical_pbft_vote_rlp_and_recovers_identity() {
    let signing_key = SigningKey::from_slice(&[0x21; 32]).unwrap();
    let vote_rlp = signed_pbft_vote(
        &signing_key,
        H256::from_low_u64_be(77),
        12,
        3,
        3,
        &VRF_SECRET_KEY,
    );

    let inspection = inspect_canonical_pbft_vote(&vote_rlp).unwrap();

    assert_eq!(inspection.status, PbftCanonicalVoteInspectionStatus::Valid);
    assert!(inspection.signature_valid);
    assert_eq!(inspection.block_hash, H256::from_low_u64_be(77));
    assert_eq!(inspection.period, 12);
    assert_eq!(inspection.round, 3);
    assert_eq!(inspection.step, 3);
    assert_eq!(inspection.vote_type, PbftVoteType::Cert);
    assert_eq!(inspection.recovered_voter, signer_address(&signing_key));
    assert_eq!(inspection.vote_hash, keccak256(&vote_rlp));
}

#[test]
fn canonical_validation_accepts_strict_vrf_and_calculates_weight() {
    let signing_key = SigningKey::from_slice(&[0x22; 32]).unwrap();
    let vote_rlp = signed_pbft_vote(
        &signing_key,
        H256::from_low_u64_be(88),
        13,
        4,
        3,
        &VRF_SECRET_KEY,
    );
    let vrf_public_key = vrf::public_key_from_secret(&VRF_SECRET_KEY).unwrap();

    let facts = PbftVoteValidationExternalFacts {
        voter_dpos_ready: true,
        voter_dpos_vote_count: 70,
        total_dpos_ready: true,
        total_dpos_vote_count: 100,
        future_dpos_state: false,
        unknown_error: false,
        vrf_key_ready: true,
        has_vrf_key: true,
        vrf_public_key,
        strict_vrf: true,
        committee_size: 100,
        number_of_proposers: 20,
        has_preverified_weight: false,
        preverified_weight: 0,
    };
    let validation = validate_canonical_pbft_vote(&vote_rlp, facts).unwrap();

    assert_eq!(validation.status, PbftVoteValidationStatus::Valid);
    assert!(validation.accepted);
    assert!(validation.vrf_valid);
    assert_eq!(validation.sortition_threshold, 100);
    assert_eq!(validation.calculated_weight, 70);
    assert_eq!(validation.recovered_voter, signer_address(&signing_key));

    let zero_sidecar = validate_canonical_pbft_vote(
        &vote_rlp,
        PbftVoteValidationExternalFacts {
            has_preverified_weight: true,
            preverified_weight: 0,
            ..facts
        },
    )
    .unwrap();
    assert_eq!(zero_sidecar.status, PbftVoteValidationStatus::Pending);
    assert!(
        !zero_sidecar.accepted && !zero_sidecar.rejected && !zero_sidecar.mark_validated_replay
    );
}

#[test]
fn canonical_proof_transplant_keeps_historical_sampling_distinct() {
    let signing_key = SigningKey::from_slice(&[0x22; 32]).unwrap();
    let block = H256::from_low_u64_be(88);
    let proof = vrf::prove(&VRF_SECRET_KEY, &legacy_vrf_message_rlp(13, 4, 3)).unwrap();
    let valid = signed_pbft_vote_with_proof(&signing_key, block, 13, 4, 3, proof);
    let transplanted = signed_pbft_vote_with_proof(&signing_key, block, 13, 5, 3, proof);
    let key = vrf::public_key_from_secret(&VRF_SECRET_KEY).unwrap();
    let facts = |strict_vrf, future_dpos_state, unknown_error| PbftVoteValidationExternalFacts {
        voter_dpos_ready: true,
        voter_dpos_vote_count: 70,
        total_dpos_ready: true,
        total_dpos_vote_count: 100,
        future_dpos_state,
        unknown_error,
        vrf_key_ready: true,
        has_vrf_key: true,
        vrf_public_key: key,
        strict_vrf,
        committee_size: 100,
        number_of_proposers: 20,
        has_preverified_weight: false,
        preverified_weight: 0,
    };
    let control = validate_canonical_pbft_vote(&valid, facts(true, false, false)).unwrap();
    assert!(control.accepted);
    assert_eq!(control.calculated_weight, 70);
    let inspection = inspect_canonical_pbft_vote(&transplanted).unwrap();
    assert!(inspection.signature_valid);
    assert_eq!(inspection.round, 5);
    assert_eq!(inspection.recovered_voter, signer_address(&signing_key));
    let mut inspected = InspectedPbftVote::from_rlp(&transplanted).unwrap();
    let sampled = inspected.validate(facts(false, false, false)).unwrap();
    assert!(sampled.accepted);
    assert!(sampled.weight_calculated);
    assert_eq!(sampled.calculated_weight, 70);
    let strict = inspected.validate(facts(true, false, false)).unwrap();
    assert_eq!(strict.status, PbftVoteValidationStatus::InvalidVrfProof);
    assert!(strict.rejected && strict.mark_validated_replay);
    assert!(!strict.vrf_valid);
    assert_eq!(
        inspected.validate(facts(false, false, false)).unwrap(),
        sampled
    );
    let mut inspected = InspectedPbftVote::from_rlp(&valid).unwrap();
    let mut wrong_key = facts(true, false, false);
    wrong_key.vrf_public_key = [0; VRF_PUBLIC_KEY_BYTES];
    assert_eq!(
        inspected.validate(facts(true, false, false)).unwrap(),
        control
    );
    assert_eq!(
        inspected.validate(wrong_key).unwrap().status,
        PbftVoteValidationStatus::InvalidVrfProof
    );
    let unavailable = validate_canonical_pbft_vote(&valid, facts(true, true, false)).unwrap();
    assert_eq!(
        unavailable.status,
        PbftVoteValidationStatus::FutureDposState
    );
    assert!(!unavailable.mark_validated_replay);
    let fault = validate_canonical_pbft_vote(&valid, facts(true, false, true)).unwrap();
    assert_eq!(fault.status, PbftVoteValidationStatus::UnknownError);
    assert!(!fault.mark_validated_replay);
    eprintln!(
        "PROOF_TRANSPLANT_DIAGNOSTIC_PASSED: signature_valid=true old_round=4 new_round=5 non_strict_weight=70 strict=InvalidVrfProof unavailable=FutureDposState fault=UnknownError"
    );
}

#[test]
fn canonical_vote_inspection_reports_peer_data_failures_as_statuses() {
    let malformed = inspect_canonical_pbft_vote(&[0x01, 0x02, 0x03]).unwrap();
    assert_eq!(
        malformed.status,
        PbftCanonicalVoteInspectionStatus::MalformedRlp
    );

    let signing_key = SigningKey::from_slice(&[0x24; 32]).unwrap();
    let mut vote_rlp = signed_pbft_vote(
        &signing_key,
        H256::from_low_u64_be(90),
        15,
        6,
        3,
        &VRF_SECRET_KEY,
    );
    let vote = Rlp::new(&vote_rlp);
    let block_hash: H256 = vote.val_at(0).unwrap();
    let sortition_rlp: Vec<u8> = vote.val_at(1).unwrap();
    let mut invalid_signature_vote = RlpStream::new_list(3);
    invalid_signature_vote.append(&block_hash);
    invalid_signature_vote.append(&sortition_rlp);
    invalid_signature_vote.append(&vec![0_u8; SIGNATURE_BYTES]);
    vote_rlp = invalid_signature_vote.out().to_vec();

    let invalid_signature = inspect_canonical_pbft_vote(&vote_rlp).unwrap();
    assert_eq!(
        invalid_signature.status,
        PbftCanonicalVoteInspectionStatus::InvalidSignature
    );
    assert!(!invalid_signature.signature_valid);
}

#[test]
fn inspection_preserves_legacy_framing_and_byte_string_checks() {
    let signing_key = SigningKey::from_slice(&[0x21; 32]).unwrap();
    let canonical = signed_pbft_vote(
        &signing_key,
        H256::repeat_byte(0x55),
        4,
        3,
        2,
        &VRF_SECRET_KEY,
    );
    let inspection = inspect_canonical_pbft_vote(&canonical).unwrap();
    let mut trailing = canonical.clone();
    trailing.push(0x80);
    let with_weight = inspect_canonical_pbft_vote(&trailing).unwrap();
    assert_eq!(
        with_weight,
        PbftCanonicalVoteInspection {
            has_embedded_weight: true,
            ..inspection
        }
    );

    let vote = Rlp::new(&canonical);
    for encoded in [&[0xc0][..], &[0x81, 0x01]] {
        let mut invalid = RlpStream::new_list(3);
        invalid.append_raw(vote.at(0).unwrap().as_raw(), 1);
        invalid.append_raw(encoded, 1);
        invalid.append_raw(vote.at(2).unwrap().as_raw(), 1);
        let error = inspect_signed_vote_fields(&invalid.out()).err().unwrap();
        let expected = Rlp::new(encoded).as_val::<Vec<u8>>().unwrap_err();
        assert_eq!(error.downcast_ref::<rlp::DecoderError>(), Some(&expected));
    }
}
