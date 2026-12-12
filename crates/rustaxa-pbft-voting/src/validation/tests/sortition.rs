//! Checks proposer selection and rounding at binomial distribution boundaries.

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
    let point = signing_key.verifying_key().to_sec1_point(false);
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
    let input = PbftPublicProposerSortitionInput {
        wallet_index: 3,
        pbft_period: legacy.pbft_period,
        pbft_round: legacy.pbft_round,
        vrf_public_key: legacy.expected_vrf_public_key,
        voter_public_key: legacy.voter_public_key,
        voter: legacy.expected_voter,
    };
    let request = prepare_public_proposer_vrf(input).unwrap();
    let proof = vrf::prove(&VRF_SECRET_KEY, request.message()).unwrap();
    for (stake, total, expected) in [
        (10, 10, PbftProposerSortitionStatus::Valid),
        (10, 10_000, PbftProposerSortitionStatus::ZeroWeight),
        (0, 0, PbftProposerSortitionStatus::ZeroStake),
        (10, 0, PbftProposerSortitionStatus::ZeroTotalDpos),
    ] {
        let local = generate_and_validate_proposer_sortition(legacy.clone(), stake, total).unwrap();
        // An invalid proof must not mask a rejection on stake.
        let host_proof = if stake == 0 || total == 0 {
            [0; VRF_PROOF_BYTES]
        } else {
            proof
        };
        let public =
            complete_public_proposer_sortition(request.clone(), host_proof, stake, total, 20)
                .unwrap();
        assert_eq!(public, local);
        assert_eq!(public.status, expected);
    }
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

#[test]
fn weight_handles_zero_and_full_probabilities() {
    let weight = |stake, total, threshold| {
        calculate_pbft_vote_weight(stake, total, threshold, &[0; VRF_OUTPUT_BYTES], &[0; 64])
    };

    assert_eq!(weight(0, 0, 0).unwrap(), 0);
    assert!(weight(1, 0, 0).is_err());
    assert_eq!(weight(3, 3, 0).unwrap(), 0);
    assert_eq!(weight(3, 3, 3).unwrap(), 3);
    assert_eq!(weight(3, u64::MAX, u64::MAX - 1).unwrap(), 3);
}

#[test]
fn binomial_weight_matches_native_cdf_boundaries() {
    use crate::validation::sortition::binomial_weight;

    // C++ VrfPbftSortition::getBinominalDistribution. The first two samples
    // round to F(0) = 0.25. The third is one double above that boundary.
    for (sample, weight) in [
        (
            "4000000000000000000000000000000000000000000000000000000000000000",
            0,
        ),
        (
            "4000000000000200000000000000000000000000000000000000000000000000",
            0,
        ),
        (
            "4000000000000400000000000000000000000000000000000000000000000000",
            1,
        ),
    ] {
        assert_eq!(
            binomial_weight(2, 0.5, &sample.parse().unwrap()).unwrap(),
            weight
        );
    }
    // C++ compares rounded CDF values, including zeros and ones in the tails.
    assert_eq!(binomial_weight(2000, 0.5, &H256::zero()).unwrap(), 0);
    assert_eq!(
        binomial_weight(2000, 0.5, &H256::repeat_byte(0xff)).unwrap(),
        1185
    );
    assert_eq!(binomial_weight(3, 1.0, &H256::zero()).unwrap(), 0);
}

#[test]
fn proposer_debug_omits_secret() {
    let request = proposer_sortition_request();
    let secret = format!("{:?}", request.vrf_secret);
    assert!(!format!("{request:?}").contains(&secret));
    let prepared = prepare_and_validate_pbft_proposer_sortition_request(request).unwrap();
    assert!(!format!("{prepared:?}").contains(&secret));
}

fn check_native_weights(vectors: &str) {
    for line in vectors.lines() {
        let fields: Vec<_> = line.split_whitespace().collect();
        let [stake, total, threshold, hash, expected] = fields.as_slice() else {
            panic!("invalid native weight vector: {line}");
        };
        let probability =
            threshold.parse::<u64>().unwrap() as f64 / total.parse::<u64>().unwrap() as f64;
        let actual = crate::validation::sortition::binomial_weight(
            stake.parse().unwrap(),
            probability,
            &hash.parse().unwrap(),
        )
        .unwrap();
        assert_eq!(actual, expected.parse::<u64>().unwrap(), "{line}");
    }
}

#[test]
fn boost_weight_rounding_boundaries() {
    check_native_weights(include_str!("boost_weight_boundaries.tsv"));
}

#[test]
#[ignore = "requires an external C++ weight corpus"]
fn external_native_weights() {
    let source = std::env::var("PBFT_NATIVE_WEIGHT_CORPUS").expect("path to native weight corpus");
    check_native_weights(&std::fs::read_to_string(source).unwrap());
}
