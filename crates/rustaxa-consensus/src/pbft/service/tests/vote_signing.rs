//! Checks local vote signing, publication, and typed errors.

use super::*;
use crate::maybe_broadcast_votes::{
    ConsensusVoteTransportRequest, MaybeBroadcastVotesActionId, MaybeBroadcastVotesInput,
    VoteBroadcastAcknowledgement, VoteBroadcastCounters, VoteBroadcastFamily,
    select_maybe_broadcast_votes, validate_maybe_broadcast_votes_acknowledgements,
};

#[test]
fn local_generated_vote_task_publishes_admission_and_own_vote_together() {
    let (path, storage) = temp_storage("pbft_local_generated_vote_atomic");
    let service = PbftService::restore(storage.clone(), config(0)).unwrap();
    let final_chain = final_chain_with_vote_validator(
        storage.clone(),
        voter_from_secret(&NODE_SECRET),
        vrf::public_key_from_secret(&VRF_SECRET).unwrap(),
        5_000,
    );
    let vote = generated_vote_at_period(H256::repeat_byte(0x80), 1);
    service.enable_validator_vote_metrics();
    assert_eq!(
        service.validator_participation().last_vote_unix_seconds,
        None
    );
    assert_eq!(
        service.validator_vote_counts(),
        ValidatorVoteCounts::default()
    );

    let admit = |service: &PbftService| {
        service
            .admit_and_persist_local_generated_vote(
                &final_chain,
                &vote.vote_rlp,
                vote_validation_request(false, 0),
                PbftVoteEventFactFlags {
                    vote_already_known: false,
                    carries_proposed_block: true,
                    valid_stale_reward_vote: false,
                },
                PbftVoteProgressContext {
                    current_period: 1,
                    current_round: 2,
                    max_future_period_delta: u64::MAX,
                    two_t_plus_one_threshold: None,
                    require_proposed_block_sidecar: false,
                    slashing_enabled: true,
                },
                &[],
            )
            .unwrap()
    };
    let result = admit(&service);

    assert!(result.validation.accepted);
    assert!(result.transaction.transition_published);
    assert_eq!(result.transaction.persistence_applied_writes, 1);
    assert_eq!(service.verified_votes_size().unwrap(), 1);
    let own_votes = storage.pbft().own_verified_votes_rlp().unwrap();
    assert_eq!(own_votes.len(), 1);
    assert_eq!(
        own_votes[0],
        build_weighted_pbft_vote_payload(&vote.vote_rlp, result.validation.calculated_weight,)
            .unwrap()
            .vote_rlp
    );

    let expected = ValidatorVoteCounts {
        cert: 1,
        ..ValidatorVoteCounts::default()
    };
    assert_eq!(service.validator_vote_counts(), expected);
    let participation = service.validator_participation();
    assert!(participation.last_vote_unix_seconds.is_some());
    let duplicate = admit(&service);
    assert!(duplicate.transport_facts().already_present);
    assert_eq!(service.validator_vote_counts(), expected);

    let rebroadcast = |service: &PbftService| {
        let batch = select_maybe_broadcast_votes(
            service,
            MaybeBroadcastVotesInput {
                action_id: MaybeBroadcastVotesActionId(1),
                period: 1,
                round: 2,
                round_elapsed_ms: 601,
                period_elapsed_ms: 0,
                current_round_lambda_ms: 100,
                broadcast_lambda_threshold: 2,
                rebroadcast_lambda_threshold: 5,
                counters: VoteBroadcastCounters {
                    broadcast_votes: 1,
                    rebroadcast_votes: 1,
                    broadcast_reward_votes: 1,
                    rebroadcast_reward_votes: 1,
                },
            },
        )
        .unwrap()
        .unwrap();
        assert!(batch.requests.iter().any(|request| matches!(
            request,
            ConsensusVoteTransportRequest::Vote {
                family: VoteBroadcastFamily::OwnVote,
                canonical_vote_rlp,
                rebroadcast: true,
                ..
            } if *canonical_vote_rlp == own_votes[0]
        )));
        validate_maybe_broadcast_votes_acknowledgements(
            &batch,
            &batch
                .requests
                .iter()
                .map(|request| VoteBroadcastAcknowledgement {
                    request_id: request.request_id(),
                    family: request.family(),
                    succeeded: true,
                    error_code: String::new(),
                })
                .collect::<Vec<_>>(),
        )
        .unwrap();
    };
    rebroadcast(&service);
    assert_eq!(service.validator_vote_counts(), expected);
    assert_eq!(service.validator_participation(), participation);

    drop(service);
    let service = PbftService::restore(storage, config(0)).unwrap();
    service.enable_validator_vote_metrics();
    rebroadcast(&service);
    assert_eq!(
        service.validator_participation().last_vote_unix_seconds,
        None
    );
    assert_eq!(
        service.validator_vote_counts(),
        ValidatorVoteCounts::default()
    );
    drop(final_chain);
    drop(service);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn composed_service_generates_weighted_vote_bytes() {
    let (service, final_chain) = service_with_test_chain(5_000, NODE_SECRET);
    let generate = || {
        service
            .generate_signed_vote_with_weight(
                &final_chain,
                vote_input(PbftVoteType::Propose, 1, NODE_SECRET, 1),
                50,
                100,
            )
            .unwrap()
    };
    let vote = generate();
    assert!(vote.accepted);
    assert!(vote.has_weight);
    assert!(vote.weight > 0);
    let repeated = generate();
    assert_eq!(vote.vote_hash, repeated.vote_hash);
    assert_eq!(vote.vote_rlp, repeated.vote_rlp);
}

#[test]
fn composed_service_generates_weighted_zero_stake_vote() {
    let (service, final_chain) = service_with_test_chain(5_000, NODE_SECRET);
    let vote = service
        .generate_signed_vote_with_weight(
            &final_chain,
            vote_input(PbftVoteType::Propose, 1, NODE_SECRET_ZERO_STAKE, 1),
            50,
            100,
        )
        .unwrap();

    assert_eq!(vote.status, PbftVoteGenerationStatus::ZeroStake);
    assert!(!vote.accepted);
}

#[test]
fn composed_service_reports_zero_weight_as_typed_generation_status() {
    let (service, final_chain) = service_with_test_chain(5_000, NODE_SECRET);
    let vote = service
        .generate_signed_vote_with_weight(
            &final_chain,
            vote_input(PbftVoteType::Propose, 1, NODE_SECRET, 1),
            0,
            0,
        )
        .unwrap();

    assert_eq!(vote.status, PbftVoteGenerationStatus::ZeroWeight);
    assert!(!vote.accepted);
}

#[test]
fn composed_service_preserves_identity_error_before_zero_stake_status() {
    let (service, final_chain) = service_with_test_chain(5_000, NODE_SECRET);
    let mut mismatched = vote_input(PbftVoteType::Propose, 1, NODE_SECRET, 1);
    mismatched.expected_voter = H160::from([0xAA; 20]);

    let vote = service
        .generate_signed_vote_with_weight(&final_chain, mismatched, 50, 100)
        .unwrap();

    assert_eq!(vote.status, PbftVoteGenerationStatus::NodeSecretMismatch);
    assert!(!vote.accepted);
}

#[test]
fn composed_service_generates_weighted_vote_from_future_period() {
    let (service, final_chain) = service_with_test_chain(5_000, NODE_SECRET);
    assert!(
        service
            .generate_signed_vote_with_weight(
                &final_chain,
                vote_input(PbftVoteType::Propose, 1, NODE_SECRET, 99),
                50,
                100
            )
            .is_err()
    );
}

#[test]
fn composed_service_generates_weighted_vote_from_period_zero() {
    let (service, final_chain) = service_with_test_chain(5_000, NODE_SECRET);
    assert!(
        service
            .generate_signed_vote_with_weight(
                &final_chain,
                vote_input(PbftVoteType::Propose, 1, NODE_SECRET, 0),
                50,
                100
            )
            .is_err()
    );
}

#[test]
fn composed_service_rejects_invalid_weighted_vote_type() {
    let (service, final_chain) = service_with_test_chain(5_000, NODE_SECRET);
    let invalid_input = vote_input(PbftVoteType::Invalid, 1, NODE_SECRET, 1);

    let vote = service
        .generate_signed_vote_with_weight(&final_chain, invalid_input, 50, 100)
        .unwrap();

    assert_eq!(vote.status, PbftVoteGenerationStatus::InvalidVoteType);
    assert!(!vote.accepted);
}

#[test]
fn application_root_composes_filter_certify_and_finish_vote_tasks() {
    let (path, storage) = temp_storage("rustaxa_consensus_composed_state_actions");
    let service = PbftService::restore(storage.clone(), config(1)).expect("service restores");
    let final_chain = final_chain_with_vote_validator(
        storage.clone(),
        voter_from_secret(&NODE_SECRET),
        vrf::public_key_from_secret(&VRF_SECRET).unwrap(),
        100,
    );
    let dag_transaction = dag_service(storage);

    service.transition_to_filter().expect("filter commits");
    let filter = crate::compose_consensus_state_action(
        &service,
        &final_chain,
        &dag_transaction,
        crate::ConsensusStateActionRequest {
            round_elapsed_ms: 0,
            finish_poll_elapsed_ms: 0,
        },
    )
    .expect("filter composes");
    assert_eq!(filter.state, crate::PbftManagerRuntimeStateCode::Filter);
    assert!(filter.votes.is_empty(), "no proposal candidates is no work");

    service.transition_to_certify().expect("certify commits");
    let certify = crate::compose_consensus_state_action(
        &service,
        &final_chain,
        &dag_transaction,
        crate::ConsensusStateActionRequest {
            round_elapsed_ms: 1_000,
            finish_poll_elapsed_ms: 0,
        },
    )
    .expect("certify composes");
    assert!(certify.go_finish_state);
    assert!(certify.votes.is_empty());

    service.transition_to_finish().expect("finish commits");
    let finish = crate::compose_consensus_state_action(
        &service,
        &final_chain,
        &dag_transaction,
        crate::ConsensusStateActionRequest {
            round_elapsed_ms: 0,
            finish_poll_elapsed_ms: 0,
        },
    )
    .expect("finish composes");
    assert_eq!(finish.votes.len(), 1);
    assert_eq!(finish.votes[0].vote_type, PbftVoteType::Next);
    assert_eq!(finish.votes[0].block_hash, H256::zero());
    assert_eq!(
        finish.votes[0].commit,
        crate::ConsensusStateVoteCommit::None
    );

    drop(final_chain);
    drop(service);
    let _ = std::fs::remove_dir_all(path);
}
