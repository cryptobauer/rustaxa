//! Checks certificate structure separately from the weight threshold.

use super::*;

fn hash(value: u64) -> H256 {
    H256::from_low_u64_be(value)
}

mod admission;
mod admission_session;
mod process_period;
mod queue_drain;

fn cert_vote(weight: u64) -> PbftSyncCertVoteFact {
    PbftSyncCertVoteFact {
        vote_hash: hash(weight),
        block_hash: hash(9),
        period: 101,
        round: 2,
        step: 3,
        vote_type: 3,
        live_vote_valid: true,
        weight_present: true,
        weight,
    }
}

fn cert_vote_bundle(weights: Vec<u64>, threshold: u64) -> PbftSyncCertVoteBundleFact {
    PbftSyncCertVoteBundleFact {
        block_period: 101,
        block_hash: hash(9),
        votes: weights.into_iter().map(cert_vote).collect(),
        check_weight_threshold: true,
        two_t_plus_one_found: true,
        two_t_plus_one: threshold,
    }
}

#[test]
fn cert_vote_bundle_accepts_shape_and_threshold() {
    let result = validate_pbft_sync_cert_vote_bundle(cert_vote_bundle(vec![2, 3], 5));

    assert!(result.valid);
    assert_eq!(result.status, PbftSyncCertVoteBundleStatus::Accepted);
    assert_eq!(result.total_weight, 5);
    assert_eq!(result.two_t_plus_one, 5);
}

#[test]
fn cert_vote_bundle_rejects_bad_shape_and_threshold() {
    let mut fact = cert_vote_bundle(vec![2, 2], 5);
    fact.votes[1].block_hash = hash(10);
    let result = validate_pbft_sync_cert_vote_bundle(fact);
    assert!(!result.valid);
    assert_eq!(
        result.status,
        PbftSyncCertVoteBundleStatus::BlockHashMismatch
    );
    assert_eq!(result.first_bad_vote_hash, hash(2));

    let result = validate_pbft_sync_cert_vote_bundle(cert_vote_bundle(vec![2, 2], 5));
    assert!(!result.valid);
    assert_eq!(
        result.status,
        PbftSyncCertVoteBundleStatus::InsufficientWeight
    );
    assert_eq!(result.total_weight, 4);
}
