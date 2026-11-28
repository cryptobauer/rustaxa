use super::*;

#[test]
fn proposer_threshold_uses_number_of_proposers() {
    assert_eq!(
        pbft_vote_sortition_threshold(100, PbftVoteType::Propose, 50, 20).unwrap(),
        20
    );
    assert_eq!(
        pbft_vote_sortition_threshold(15, PbftVoteType::Propose, 50, 20).unwrap(),
        15
    );
    assert_eq!(
        pbft_vote_sortition_threshold(100, PbftVoteType::Soft, 50, 20).unwrap(),
        50
    );
}

fn proposer_sortition_request() -> PbftProposerSortitionRequest {
    let signing_key = SigningKey::from_slice(&[0x24; 32]).unwrap();
    let point = signing_key.verifying_key().to_encoded_point(false);
    let mut voter_public_key = [0_u8; 64];
    voter_public_key.copy_from_slice(&point.as_bytes()[1..]);
    let expected_voter = signer_address(&signing_key);
    PbftProposerSortitionRequest {
        pbft_period: 1,
        pbft_round: 1,
        number_of_proposers: 20,
        vrf_secret: VRF_SECRET_KEY,
        expected_vrf_public_key: vrf::public_key_from_secret(&VRF_SECRET_KEY).unwrap(),
        voter_public_key,
        expected_voter,
    }
}

#[test]
fn validates_and_generates_deterministic_local_proposer_sortition() {
    let request = proposer_sortition_request();

    let first = generate_and_validate_proposer_sortition(request.clone(), 10, 10).unwrap();
    let second = generate_and_validate_proposer_sortition(request, 10, 10).unwrap();

    assert_eq!(first.status, PbftProposerSortitionStatus::Valid);
    assert!(first.accepted);
    assert_eq!(second.status, first.status);
    assert_eq!(second.accepted, first.accepted);
    assert_eq!(second.error_code, first.error_code);
}

#[test]
fn staged_public_proposer_sortition_matches_secret_path() {
    let legacy = proposer_sortition_request();
    let request = prepare_public_proposer_vrf(PbftPublicProposerSortitionInput {
        wallet_index: 3,
        pbft_period: legacy.pbft_period,
        pbft_round: legacy.pbft_round,
        vrf_public_key: legacy.expected_vrf_public_key,
        voter_public_key: legacy.voter_public_key,
        voter: legacy.expected_voter,
    })
    .unwrap();
    let proof = vrf::prove(&VRF_SECRET_KEY, &request.message).unwrap();
    let result = complete_public_proposer_sortition(request, proof, 10, 10, 20).unwrap();
    assert_eq!(result.status, PbftProposerSortitionStatus::Valid);
    assert!(result.accepted);
}

#[test]
fn returns_zero_total_status_when_total_dpos_votes_is_zero() {
    let request = proposer_sortition_request();
    let result = generate_and_validate_proposer_sortition(request, 10, 0).unwrap();

    assert_eq!(result.status, PbftProposerSortitionStatus::ZeroTotalDpos);
    assert!(!result.accepted);
}

#[test]
fn returns_zero_weight_for_deterministic_ineligible_proposer_output() {
    let request = proposer_sortition_request();
    let result = generate_and_validate_proposer_sortition(request, 10, 10_000).unwrap();

    assert_eq!(result.status, PbftProposerSortitionStatus::ZeroWeight);
    assert!(!result.accepted);
}

#[test]
fn prevalidates_request_identity_before_generation() {
    let mut request = proposer_sortition_request();
    request.expected_voter = H160::zero();
    let err = prepare_and_validate_pbft_proposer_sortition_request(request).unwrap_err();
    assert!(
        err.to_string()
            .contains("PBFT_PROPOSER_SORTITION_INVALID_VOTER_IDENTITY")
    );
}

#[test]
fn rejects_zero_proposer_count_during_request_prevalidation() {
    let mut request = proposer_sortition_request();
    request.number_of_proposers = 0;

    let err = prepare_and_validate_pbft_proposer_sortition_request(request).unwrap_err();

    assert!(
        err.to_string()
            .contains("PBFT_PROPOSER_SORTITION_ZERO_PROPOSER_COUNT")
    );
}
