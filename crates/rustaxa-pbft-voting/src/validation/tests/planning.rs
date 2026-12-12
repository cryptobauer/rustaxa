//! Checks which validation failures can mark the replay cache.

use super::*;

fn vote_fact() -> PbftVoteValidationFact {
    PbftVoteValidationFact {
        vote_type: PbftVoteType::Cert,
        dpos_vote_count_ready: true,
        dpos_vote_count: 10,
        vrf_key_ready: true,
        has_vrf_key: true,
        signature_ready: true,
        signature_valid: true,
        vrf_sortition_ready: true,
        vrf_sortition_valid: true,
        total_dpos_vote_count_ready: true,
        total_dpos_vote_count: 100,
        weight_ready: true,
        weight: 3,
        future_dpos_state: false,
        unknown_error: false,
        committee_size: 50,
        number_of_proposers: 20,
    }
}

#[test]
fn accepts_valid_vote_facts_and_marks_replay() {
    let plan = plan_pbft_vote_validation(vote_fact());

    assert_eq!(plan.status, PbftVoteValidationStatus::Valid);
    assert!(plan.accepted);
    assert!(plan.mark_validated_replay);
    assert_eq!(plan.sortition_threshold, 50);
}

#[test]
fn rejects_future_state_without_replay_marker() {
    let mut fact = vote_fact();
    fact.dpos_vote_count_ready = false;
    fact.future_dpos_state = true;

    let plan = plan_pbft_vote_validation(fact);

    assert_eq!(plan.status, PbftVoteValidationStatus::FutureDposState);
    assert!(plan.rejected);
    assert!(!plan.mark_validated_replay);
}

#[test]
fn rejects_post_dpos_failures_with_replay_marker() {
    for (fact, status) in [
        {
            let mut fact = vote_fact();
            fact.dpos_vote_count = 0;
            (fact, PbftVoteValidationStatus::ZeroStake)
        },
        {
            let mut fact = vote_fact();
            fact.has_vrf_key = false;
            (fact, PbftVoteValidationStatus::MissingVrfKey)
        },
        {
            let mut fact = vote_fact();
            fact.signature_valid = false;
            (fact, PbftVoteValidationStatus::InvalidSignature)
        },
        {
            let mut fact = vote_fact();
            fact.vrf_sortition_valid = false;
            (fact, PbftVoteValidationStatus::InvalidVrfProof)
        },
        {
            let mut fact = vote_fact();
            fact.weight = 0;
            (fact, PbftVoteValidationStatus::ZeroWeight)
        },
    ] {
        let plan = plan_pbft_vote_validation(fact);
        assert_eq!(plan.status, status);
        assert!(plan.rejected);
        assert!(plan.mark_validated_replay);
    }
}

#[test]
fn exposes_threshold_before_weight_is_ready() {
    let mut fact = vote_fact();
    fact.weight_ready = false;
    fact.weight = 0;

    let plan = plan_pbft_vote_validation(fact);

    assert_eq!(plan.status, PbftVoteValidationStatus::Pending);
    assert!(plan.mark_validated_replay);
    assert!(plan.has_sortition_threshold);
    assert_eq!(plan.sortition_threshold, 50);
}

#[test]
fn replay_starts_after_voter_stake_is_ready() {
    let valid = vote_fact();
    let mut fact = PbftVoteValidationFact {
        vote_type: PbftVoteType::Invalid,
        future_dpos_state: true,
        unknown_error: true,
        dpos_vote_count_ready: false,
        vrf_key_ready: false,
        ..valid
    };
    let decision = |fact| {
        let plan = plan_pbft_vote_validation(fact);
        (plan.status, plan.mark_validated_replay)
    };
    use PbftVoteValidationStatus as Status;
    assert_eq!(decision(fact), (Status::InvalidVoteType, false));
    fact.vote_type = valid.vote_type;
    assert_eq!(decision(fact), (Status::FutureDposState, false));
    fact.future_dpos_state = false;
    assert_eq!(decision(fact), (Status::UnknownError, false));
    fact.unknown_error = false;
    assert_eq!(decision(fact), (Status::Pending, false));
    fact.dpos_vote_count_ready = true;
    assert_eq!(decision(fact), (Status::Pending, true));
}
