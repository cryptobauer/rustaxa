//! Checks staged and direct signing against canonical vote bytes and reference weights.

use super::*;
use crate::test_keys::{NODE_SECRET, VRF_SECRET};
use crate::validation::{
    PbftCanonicalVoteInspectionStatus, PbftVoteValidationExternalFacts,
    inspect_canonical_pbft_vote, validate_canonical_pbft_vote,
};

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
    let proof = vrf::prove(&VRF_SECRET, vrf_request.message()).unwrap();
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
    assert_eq!(vote.vote_hash, rustaxa_types::keccak256(&vote.vote_rlp));

    // C++ PbftVote::sha3 with this wallet and these vote coordinates.
    assert_eq!(
        vote.vote_hash,
        "4d3150c7c86c028cf26f70a7053ec99fb25489146c8330b67830145e945f9550"
            .parse()
            .unwrap()
    );
    assert_eq!(
        vote.signing_hash,
        "0da44eb4bf5e11b5e8a6eb84d270e41eeecbe55e3f196a4fe60f6acd6eafff38"
            .parse()
            .unwrap()
    );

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
fn cert_vote_with_2000_stake_matches_cpp_weight() {
    // PbftVote::calculateWeight for this signed vote at period 11, round 2, step 3.
    let input = input(PbftVoteType::Cert, 3);
    let vote = generate_pbft_vote_with_weight(
        input.clone(),
        PbftVoteWeightFacts {
            voter_dpos_vote_count: 2000,
            total_dpos_vote_count: 2000,
            committee_size: 1000,
            number_of_proposers: 20,
        },
    )
    .unwrap();
    assert_eq!(
        vote.vote_hash,
        "4d3150c7c86c028cf26f70a7053ec99fb25489146c8330b67830145e945f9550"
            .parse()
            .unwrap()
    );
    assert_eq!(vote.weight, 997);
    let validation = validate_canonical_pbft_vote(
        &vote.vote_rlp,
        PbftVoteValidationExternalFacts {
            voter_dpos_ready: true,
            voter_dpos_vote_count: 2000,
            total_dpos_ready: true,
            total_dpos_vote_count: 2000,
            future_dpos_state: false,
            unknown_error: false,
            vrf_key_ready: true,
            has_vrf_key: true,
            vrf_public_key: input.expected_vrf_public_key,
            strict_vrf: true,
            committee_size: 1000,
            number_of_proposers: 20,
            has_preverified_weight: false,
            preverified_weight: 0,
        },
    )
    .unwrap();
    assert!(validation.accepted && validation.weight_calculated);
    assert_eq!(validation.calculated_weight, 997);
}

#[test]
fn staged_public_identity_generation_builds_canonical_vote() {
    let signing_request = staged_signing_request();
    let signing_key = SigningKey::from_slice(&NODE_SECRET).unwrap();
    let signature = sign_hash(&signing_key, signing_request.signing_hash()).unwrap();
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
    let signature = sign_hash(&other_key, signing_request.signing_hash()).unwrap();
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
fn rejected_weighted_votes_retain_the_signed_identity() {
    let input = input(PbftVoteType::Cert, 3);
    let signed = generate_pbft_vote(input.clone()).unwrap();
    for (stake, total, committee, status) in [
        (0, 0, 50, PbftVoteGenerationStatus::ZeroStake),
        (100, 0, 50, PbftVoteGenerationStatus::ZeroTotalDpos),
        (100, 100, 0, PbftVoteGenerationStatus::ZeroWeight),
    ] {
        let vote = generate_pbft_vote_with_weight(
            input.clone(),
            PbftVoteWeightFacts {
                voter_dpos_vote_count: stake,
                total_dpos_vote_count: total,
                committee_size: committee,
                number_of_proposers: 20,
            },
        )
        .unwrap();
        assert_eq!(vote.status, status);
        assert!(!vote.accepted);
        assert!(vote.vote_rlp.is_empty());
        assert_eq!(vote.vote_hash, signed.vote_hash);
        assert_eq!(vote.signing_hash, signed.signing_hash);
        assert_eq!(vote.vrf_proof, signed.vrf_proof);
        assert_eq!(vote.voter_public_key, signed.voter_public_key);
    }
}

#[test]
fn accepts_next_vote_for_steps_greater_than_three() {
    let vote = generate_pbft_vote(input(PbftVoteType::Next, 7)).unwrap();
    assert!(vote.accepted);
    assert_eq!(vote.vote_type, PbftVoteType::Next);
}

#[test]
fn generation_input_debug_omits_signing_secrets() {
    let input = input(PbftVoteType::Cert, 3);
    let debug = format!("{input:?}");
    assert!(!debug.contains(&format!("{:?}", input.node_secret)));
    assert!(!debug.contains(&format!("{:?}", input.vrf_secret)));
}
