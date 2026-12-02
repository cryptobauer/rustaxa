//! Checks round weight grouping, cursor changes and local selection outcomes.

use super::*;
use crate::verified_votes::{TwoTPlusOneVotedBlockType, VerifiedVote};

#[test]
fn round_sample_tracks_weight_for_one_value_and_the_live_step() {
    let (_path, storage) = temp_storage("pbft_round_sample");
    let mut policy = config(0);
    policy.committee_size = 5;
    let service = PbftService::restore(storage.clone(), policy).unwrap();
    let final_chain = final_chain_with_vote_validator(
        storage,
        voter_from_secret(&NODE_SECRET),
        vrf::public_key_from_secret(&VRF_SECRET).unwrap(),
        5_000,
    );
    let sample = || service.validator_round_status().unwrap();
    let start = sample();
    assert_eq!(start.soft, VoteQuorumStatus::default());
    assert_eq!(start.next_value, None);
    for kind in [PbftVoteType::Soft, PbftVoteType::Next] {
        assert_eq!(
            service
                .public_vote_threshold(&final_chain, start.period - 1, kind)
                .unwrap()
                .threshold,
            4
        );
    }
    assert_eq!(
        sample().soft,
        VoteQuorumStatus {
            weight: 0,
            threshold: Some(4)
        }
    );

    let add = |id, block: u64, step, kind, weight| {
        let vote = VerifiedVote::new(
            H256::from_low_u64_be(id),
            H256::from_low_u64_be(block),
            H160::from_low_u64_be(id),
            start.period,
            start.round,
            step,
            kind,
            weight,
        )
        .unwrap();
        service
            .verified_votes()
            .lock()
            .unwrap()
            .verified_votes_mut()
            .add_verified_vote(vote, Some(4))
            .unwrap()
    };
    let soft = PbftVoteType::Soft;
    assert!(add(1, 10, 2, soft, 2).inserted);
    assert!(add(2, 20, 2, soft, 2).inserted);
    assert!(!add(2, 20, 2, soft, 2).inserted);
    assert_eq!(sample().soft.weight, 2);
    assert!(
        service
            .verified_votes_get_two_t_plus_one_voted_block(
                start.period,
                start.round,
                TwoTPlusOneVotedBlockType::SoftVotedBlock
            )
            .unwrap()
            .is_none()
    );
    assert!(
        add(3, 10, 2, soft, 2)
            .threshold_decision
            .unwrap()
            .two_t_plus_one_reached
    );
    assert_eq!(sample().soft.weight, 4);
    assert_eq!(
        service
            .verified_votes_get_two_t_plus_one_voted_block(
                start.period,
                start.round,
                TwoTPlusOneVotedBlockType::SoftVotedBlock
            )
            .unwrap()
            .unwrap()
            .block_hash,
        H256::from_low_u64_be(10)
    );
    service.transition_to_filter().unwrap();
    service.transition_to_certify().unwrap();
    service.transition_to_finish().unwrap();
    let next = PbftVoteType::Next;
    assert_eq!(sample().phase, "finish");
    let step = sample().step;
    assert!(
        add(4, 0, step, next, 2)
            .threshold_decision
            .unwrap()
            .t_plus_one_reached
    );
    add(5, 10, step, next, 3);
    assert_eq!(sample().next_step_threshold, Some(2));
    assert_eq!(sample().next_null.unwrap().weight, 2);
    assert_eq!(sample().next_value.unwrap().weight, 3);
    service.transition_to_finish_polling().unwrap();
    assert_eq!(sample().next_value.unwrap().weight, 0);
    assert_eq!(sample().next_null.unwrap().weight, 0);
    service.reset_consensus(start.round + 1).unwrap();
    let rolled = sample();
    assert_eq!(
        (rolled.round, rolled.step, rolled.phase),
        (start.round + 1, 1, "value_proposal")
    );
    assert_eq!(
        rolled.soft,
        VoteQuorumStatus {
            weight: 0,
            threshold: Some(4)
        }
    );
    assert_eq!(rolled.cert.threshold, None);
    assert_eq!(rolled.next_null, None);
}

#[test]
fn local_wallet_screen_reports_real_zero_weight_separately_from_zero_stake() {
    use crate::pbft_vote_validation::{
        PbftPublicProposerSortitionInput, prepare_public_proposer_vrf,
    };
    let (_path, storage) = temp_storage("pbft_selection_sample");
    let service = PbftService::restore(storage.clone(), config(0)).unwrap();
    let vrf_key = vrf::public_key_from_secret(&VRF_SECRET).unwrap();
    let final_chain = final_chain_with_vote_validators_and_delay(
        storage,
        &[
            (voter_from_secret(&NODE_SECRET), vrf_key, 1_000),
            (voter_from_secret(&NODE_SECRET_TWO), [9; 32], 29_000),
        ],
        0,
    );
    service.enable_validator_vote_metrics();
    let screen = |secret, period, round| {
        let identity = proposer_sortition_request(secret, period, round, 1);
        let request = prepare_public_proposer_vrf(PbftPublicProposerSortitionInput {
            wallet_index: 0,
            pbft_period: period,
            pbft_round: round,
            vrf_public_key: vrf_key,
            voter_public_key: identity.voter_public_key,
            voter: identity.expected_voter,
        })
        .unwrap();
        let proof = vrf::prove(&VRF_SECRET, request.message()).unwrap().to_vec();
        service.complete_public_proposer_sortition(&final_chain, request, proof)
    };
    assert_eq!(
        screen(NODE_SECRET, 1, 1).unwrap().status,
        PbftProposerSortitionStatus::ZeroWeight
    );
    assert_eq!(
        screen(NODE_SECRET_ZERO_STAKE, 1, 1).unwrap().status,
        PbftProposerSortitionStatus::ZeroStake
    );
    assert!(screen(NODE_SECRET, 30, 1).is_err());
    let prepare_signing = |secret, kind, step| {
        use crate::pbft_vote_generation::{PbftVoteGenerationPublicInput, prepare_pbft_vote_vrf};
        let identity = proposer_sortition_request(secret, 1, 1, 1);
        let request = prepare_pbft_vote_vrf(PbftVoteGenerationPublicInput {
            wallet_index: 0,
            block_hash: H256::from_low_u64_be(1),
            vote_type: kind,
            period: 1,
            round: 1,
            step,
            voter: identity.expected_voter,
            voter_public_key: identity.voter_public_key,
            vrf_public_key: vrf_key,
        })
        .unwrap();
        let proof = vrf::prove(&VRF_SECRET, request.message()).unwrap();
        service
            .prepare_state_vote_signing(&final_chain, request, proof.to_vec())
            .unwrap()
    };
    assert!(prepare_signing(NODE_SECRET, PbftVoteType::Propose, 1).is_none());
    assert!(prepare_signing(NODE_SECRET, PbftVoteType::Soft, 2).is_none());
    assert!(prepare_signing(NODE_SECRET_ZERO_STAKE, PbftVoteType::Cert, 3).is_none());
    let counts = service.validator_vote_outcomes();
    assert_eq!(counts.selection[0], [0, 1, 1, 0, 1]);
    assert_eq!(counts.selection[1], [0, 1, 0, 0, 0]);
    assert_eq!(counts.selection[2], [0, 0, 1, 0, 0]);
    assert_eq!(counts.selection[3], [0; 5]);
    assert_eq!(
        service.validator_vote_counts(),
        ValidatorVoteCounts::default()
    );
}

#[test]
fn round_sample_keeps_off_step_and_higher_round_decisions() {
    let (_path, storage) = temp_storage("pbft_off_step_sample");
    let service = PbftService::restore(storage, config(0)).unwrap();
    let cursor = service.manager_snapshot();
    let (period, round) = (cursor.period, cursor.round);
    let vote = |id, round, step, block: u64| {
        VerifiedVote::new(
            H256::from_low_u64_be(id),
            H256::from_low_u64_be(block),
            H160::from_low_u64_be(id),
            period,
            round,
            step,
            PbftVoteType::try_from(step.min(4) as u8).unwrap(),
            4,
        )
        .unwrap()
    };
    let add = |vote| {
        service
            .verified_votes()
            .lock()
            .unwrap()
            .verified_votes_mut()
            .add_verified_vote(vote, Some(4))
            .unwrap()
    };
    add(vote(1, round, 2, 0));
    add(vote(2, round, 3, 0));
    add(vote(3, round, 7, 0));
    let sample = || {
        let status = service.validator_round_status().unwrap();
        let guard = service.verified_votes().lock().unwrap();
        let votes = guard.verified_votes();
        assert_eq!(
            votes.observed_next_round(period, round),
            votes.determine_new_round(period, round)
        );
        status
    };
    let status = sample();
    assert_eq!(status.network_next_step, Some(7));
    assert_eq!(status.next_value, None);
    assert_eq!(
        status.next_round,
        Some(ValidatorNextRoundStatus {
            target_round: round + 1,
            source_round: round,
            source_step: 7,
            source: "next_null",
        })
    );
    assert_eq!((status.soft.weight, status.soft_marker), (0, Some("null")));
    assert_eq!((status.cert.weight, status.cert_marker), (0, Some("null")));
    add(vote(4, round + 2, 4, 0));
    assert_eq!(sample().next_round.unwrap().source_round, round + 2);
    add(vote(5, round + 2, 6, 11));
    let decision = sample().next_round;
    assert_eq!(
        decision,
        Some(ValidatorNextRoundStatus {
            target_round: round + 3,
            source_round: round + 2,
            source_step: 6,
            source: "next_value",
        })
    );
    let later = vote(6, round + 3, 8, 12);
    let saved = service
        .verified_votes()
        .lock()
        .unwrap()
        .verified_votes()
        .checkpoint_vote((&later).into());
    add(later);
    assert_eq!(sample().next_round.unwrap().target_round, round + 4);
    service
        .verified_votes()
        .lock()
        .unwrap()
        .verified_votes_mut()
        .restore_vote(saved);
    assert_eq!(sample().next_round, decision);
    service
        .verified_votes()
        .lock()
        .unwrap()
        .verified_votes_mut()
        .cleanup_votes_by_period(period + 1);
    assert_eq!(sample().next_round, None);
    assert_eq!(sample().network_next_step, None);
}
