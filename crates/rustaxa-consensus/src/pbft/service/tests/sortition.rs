//! Checks native proposer sortition and validation results.

use super::*;

#[test]
fn composed_service_generates_and_validates_local_proposer_sortition() {
    let (service, final_chain) = service_with_test_chain(5_000, NODE_SECRET);
    let request = proposer_sortition_request(NODE_SECRET, 1, 1, 100);

    let result = service
        .generate_and_validate_proposer_sortition(&final_chain, request)
        .unwrap();

    assert_eq!(result.status, PbftProposerSortitionStatus::Valid);
    assert!(result.accepted);
    assert_eq!(result.error_code, "");
}

#[test]
fn composed_service_generates_and_validates_local_proposer_sortition_deterministically() {
    let (service, final_chain) = service_with_test_chain(5_000, NODE_SECRET);
    let request = proposer_sortition_request(NODE_SECRET, 1, 1, 100);

    let first = service
        .generate_and_validate_proposer_sortition(&final_chain, request)
        .unwrap();
    let second = service
        .generate_and_validate_proposer_sortition(
            &final_chain,
            proposer_sortition_request(NODE_SECRET, 1, 1, 100),
        )
        .unwrap();

    assert_eq!(first.status, second.status);
    assert_eq!(first.accepted, second.accepted);
    assert_eq!(first.error_code, second.error_code);
}

#[test]
fn composed_service_reports_proposer_sortition_zero_stake_as_typed_status() {
    let (service, final_chain) = service_with_test_chain(5_000, NODE_SECRET);
    let request = proposer_sortition_request(NODE_SECRET_ZERO_STAKE, 1, 1, 100);

    let result = service
        .generate_and_validate_proposer_sortition(&final_chain, request)
        .unwrap();

    assert_eq!(result.status, PbftProposerSortitionStatus::ZeroStake);
    assert!(!result.accepted);
}

#[test]
fn composed_service_reports_proposer_sortition_future_as_typed_status() {
    let (service, final_chain) = service_with_test_chain(5_000, NODE_SECRET);
    let request = proposer_sortition_request(NODE_SECRET, 99, 1, 100);

    let result = service
        .generate_and_validate_proposer_sortition(&final_chain, request)
        .unwrap();

    assert_eq!(result.status, PbftProposerSortitionStatus::FutureDposState);
}

#[test]
fn composed_service_errors_on_proposer_sortition_period_zero() {
    let (service, final_chain) = service_with_test_chain(5_000, NODE_SECRET);
    let request = proposer_sortition_request(NODE_SECRET, 0, 1, 100);

    let err = service
        .generate_and_validate_proposer_sortition(&final_chain, request)
        .expect_err("period 0 must underflow");
    assert!(
        err.to_string()
            .contains("PBFT_PROPOSER_SORTITION_PERIOD_UNDERFLOW")
    );
}

#[test]
fn composed_service_errors_on_proposer_sortition_identity_mismatch() {
    let (service, final_chain) = service_with_test_chain(5_000, NODE_SECRET);
    let mut request = proposer_sortition_request(NODE_SECRET, 1, 1, 100);
    request.expected_voter = H160::from([0xAA; 20]);

    let err = service
        .generate_and_validate_proposer_sortition(&final_chain, request)
        .expect_err("identity mismatch must be a boundary error");
    assert!(
        err.to_string()
            .contains("PBFT_PROPOSER_SORTITION_INVALID_VOTER_IDENTITY")
    );
}

#[test]
fn composed_service_validates_proposer_sortition_identity_before_future_period_lookup() {
    let (service, final_chain) = service_with_test_chain(5_000, NODE_SECRET);
    let mut request = proposer_sortition_request(NODE_SECRET, 99, 1, 100);
    request.expected_voter = H160::from([0xAA; 20]);

    let err = service
        .generate_and_validate_proposer_sortition(&final_chain, request)
        .expect_err("identity mismatch must be checked before FinalChain state");
    assert!(
        err.to_string()
            .contains("PBFT_PROPOSER_SORTITION_INVALID_VOTER_IDENTITY")
    );
}

#[test]
fn composed_service_validates_proposer_sortition_vrf_public_key_before_future_period_lookup() {
    let (service, final_chain) = service_with_test_chain(5_000, NODE_SECRET);
    let mut request = proposer_sortition_request(NODE_SECRET, 99, 1, 100);
    request.expected_vrf_public_key = [0_u8; 32];

    let err = service
        .generate_and_validate_proposer_sortition(&final_chain, request)
        .expect_err("vrf mismatch must be checked before FinalChain state");
    assert!(
        err.to_string()
            .contains("PBFT_PROPOSER_SORTITION_INVALID_VRF_PUBLIC_KEY")
    );
}

#[test]
fn composed_service_errors_on_proposer_sortition_vrf_mismatch() {
    let (service, final_chain) = service_with_test_chain(5_000, NODE_SECRET);
    let mut request = proposer_sortition_request(NODE_SECRET, 1, 1, 100);
    request.expected_vrf_public_key = [0_u8; 32];

    let err = service
        .generate_and_validate_proposer_sortition(&final_chain, request)
        .expect_err("vrf public key mismatch must be a boundary error");
    assert!(
        err.to_string()
            .contains("PBFT_PROPOSER_SORTITION_INVALID_VRF_PUBLIC_KEY")
    );
}
