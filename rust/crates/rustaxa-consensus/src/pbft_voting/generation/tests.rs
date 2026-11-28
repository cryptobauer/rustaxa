use super::*;
use crate::pbft_voting::validation::{
    PbftCanonicalVoteInspectionStatus, PbftVoteValidationExternalFacts,
    inspect_canonical_pbft_vote, validate_canonical_pbft_vote,
};

const NODE_SECRET: [u8; 32] = [0x42; 32];
const VRF_SECRET: [u8; 64] = [
    0x90, 0xf5, 0x9a, 0x7e, 0xe7, 0xa3, 0x92, 0xc8, 0x11, 0xc5, 0xd2, 0x99, 0xb5, 0x57, 0xa4, 0xe0,
    0x9e, 0x61, 0x0d, 0xe7, 0xd1, 0x09, 0xd6, 0xb3, 0xfc, 0xb1, 0x9a, 0xb8, 0xd5, 0x1c, 0x9a, 0x0d,
    0x93, 0x1f, 0x5e, 0x7d, 0xb0, 0x7c, 0x99, 0x69, 0xe4, 0x38, 0xdb, 0x7e, 0x28, 0x7e, 0xab, 0xba,
    0xac, 0xa4, 0x9c, 0xa4, 0x14, 0xf5, 0xf3, 0xa4, 0x02, 0xea, 0x69, 0x97, 0xad, 0xe4, 0x00, 0x81,
];

fn input(vote_type: PbftVoteType, step: u64) -> PbftVoteGenerationInput {
    let signing_key = SigningKey::from_slice(&NODE_SECRET).unwrap();
    let public_key = public_key_from_signing_key(&signing_key);
    PbftVoteGenerationInput {
        block_hash: H256::from_low_u64_be(0xfeed),
        vote_type,
        period: 11,
        round: 2,
        step,
        node_secret: NODE_SECRET,
        vrf_secret: VRF_SECRET,
        expected_voter: address_from_public_key(&public_key),
        expected_vrf_public_key: vrf::public_key_from_secret(&VRF_SECRET).unwrap(),
    }
}

fn public_input(vote_type: PbftVoteType, step: u64) -> PbftVoteGenerationPublicInput {
    let signing_key = SigningKey::from_slice(&NODE_SECRET).unwrap();
    let voter_public_key = public_key_from_signing_key(&signing_key);
    PbftVoteGenerationPublicInput {
        wallet_index: 7,
        block_hash: H256::from_low_u64_be(0xfeed),
        vote_type,
        period: 11,
        round: 2,
        step,
        voter: address_from_public_key(&voter_public_key),
        voter_public_key,
        vrf_public_key: vrf::public_key_from_secret(&VRF_SECRET).unwrap(),
    }
}

fn staged_signing_request() -> PbftVoteSigningRequest {
    let vrf_request = prepare_pbft_vote_vrf(public_input(PbftVoteType::Cert, 3)).unwrap();
    let proof = vrf::prove(&VRF_SECRET, &vrf_request.message).unwrap();
    prepare_pbft_vote_signing(
        vrf_request,
        proof,
        PbftVoteWeightFacts {
            voter_dpos_vote_count: 100,
            total_dpos_vote_count: 100,
            committee_size: 50,
            number_of_proposers: 20,
        },
    )
    .unwrap()
    .expect("full stake must be selected")
}

#[test]
fn generates_canonical_signed_pbft_vote_bytes() {
    let vote = generate_pbft_vote(input(PbftVoteType::Cert, 3)).unwrap();
    assert!(vote.accepted);
    assert!(!vote.has_weight);
    assert_eq!(vote.weight, 0);
    assert_eq!(vote.vote_hash, keccak256(&vote.vote_rlp));

    let inspection = inspect_canonical_pbft_vote(&vote.vote_rlp).unwrap();
    assert_eq!(inspection.status, PbftCanonicalVoteInspectionStatus::Valid);
    assert_eq!(inspection.vote_hash, vote.vote_hash);
    assert_eq!(inspection.signing_hash, vote.signing_hash);
    assert_eq!(inspection.recovered_voter, vote.voter);
    assert_eq!(inspection.vote_type, PbftVoteType::Cert);
}

#[test]
fn generates_weighted_vote_bytes_that_validate() {
    let input = input(PbftVoteType::Propose, 1);
    let vote = generate_pbft_vote_with_weight(
        input.clone(),
        PbftVoteWeightFacts {
            voter_dpos_vote_count: 100,
            total_dpos_vote_count: 100,
            committee_size: 50,
            number_of_proposers: 100,
        },
    )
    .unwrap();
    assert!(vote.accepted);
    assert!(vote.has_weight);
    assert_eq!(vote.weight, 100);

    let validation = validate_canonical_pbft_vote(
        &vote.vote_rlp,
        PbftVoteValidationExternalFacts {
            voter_dpos_ready: true,
            voter_dpos_vote_count: 100,
            total_dpos_ready: true,
            total_dpos_vote_count: 100,
            future_dpos_state: false,
            unknown_error: false,
            vrf_key_ready: true,
            has_vrf_key: true,
            vrf_public_key: input.expected_vrf_public_key,
            strict_vrf: true,
            committee_size: 50,
            number_of_proposers: 100,
            has_preverified_weight: false,
            preverified_weight: 0,
        },
    )
    .unwrap();
    assert!(validation.accepted);
    assert_eq!(validation.calculated_weight, vote.weight);
}

#[test]
fn staged_public_identity_generation_builds_canonical_vote() {
    let signing_request = staged_signing_request();
    let signing_key = SigningKey::from_slice(&NODE_SECRET).unwrap();
    let signature = sign_hash(&signing_key, signing_request.signing_hash).unwrap();
    let vote = complete_pbft_vote_signing(signing_request, signature.to_vec()).unwrap();

    assert!(vote.accepted);
    assert!(vote.has_weight);
    assert_eq!(vote.voter, public_input(PbftVoteType::Cert, 3).voter);
    let inspection = inspect_canonical_pbft_vote(&vote.vote_rlp).unwrap();
    assert!(inspection.signature_valid);
    assert_eq!(inspection.signing_hash, vote.signing_hash);
}

#[test]
fn staged_signer_rejects_malformed_signature() {
    let error = complete_pbft_vote_signing(staged_signing_request(), vec![0; 64])
        .unwrap_err()
        .to_string();
    assert_eq!(error, "PBFT_VOTE_GENERATION_INVALID_SIGNATURE_LENGTH");
}

#[test]
fn staged_signer_rejects_public_identity_mismatch() {
    let signing_request = staged_signing_request();
    let other_key = SigningKey::from_slice(&[0x24; 32]).unwrap();
    let signature = sign_hash(&other_key, signing_request.signing_hash).unwrap();
    let error = complete_pbft_vote_signing(signing_request, signature.to_vec())
        .unwrap_err()
        .to_string();
    assert_eq!(error, "PBFT_VOTE_GENERATION_SIGNATURE_IDENTITY_MISMATCH");
}

#[test]
fn rejects_vote_type_step_mismatch() {
    let vote = generate_pbft_vote(input(PbftVoteType::Soft, 3)).unwrap();
    assert_eq!(vote.status, PbftVoteGenerationStatus::InvalidVoteType);
    assert!(!vote.accepted);
    assert!(vote.vote_rlp.is_empty());
}

#[test]
fn rejects_zero_stake_weighted_generation() {
    let vote = generate_pbft_vote_with_weight(
        input(PbftVoteType::Cert, 3),
        PbftVoteWeightFacts {
            voter_dpos_vote_count: 0,
            total_dpos_vote_count: 100,
            committee_size: 50,
            number_of_proposers: 20,
        },
    )
    .unwrap();
    assert_eq!(vote.status, PbftVoteGenerationStatus::ZeroStake);
    assert!(!vote.accepted);
}

#[test]
fn accepts_next_vote_for_steps_greater_than_three() {
    let vote = generate_pbft_vote(input(PbftVoteType::Next, 7)).unwrap();
    assert!(vote.accepted);
    assert_eq!(vote.vote_type, PbftVoteType::Next);
}
