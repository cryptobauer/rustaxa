//! Checks vote admission, replay, and slashing facts.

use super::*;

#[test]
fn composed_vote_admission_accepts_preverified_weight() {
    let (_path, storage) = temp_storage("pbft_service_vote_admission_preverified");
    let service = PbftService::restore(storage.clone(), config(0)).unwrap();
    let voter = voter_from_secret(&NODE_SECRET);
    let final_chain = final_chain_with_vote_validator(
        storage,
        voter,
        vrf::public_key_from_secret(&VRF_SECRET).unwrap(),
        5_000,
    );
    let vote = generated_vote_at_period(H256::repeat_byte(0x73), 12);

    let result = service
        .admit_and_persist_verified_vote_with_final_chain(
            &final_chain,
            &vote.vote_rlp,
            vote_validation_request(true, 40),
            vote_event_flags(),
            vote_progress_context(80),
            &[],
        )
        .unwrap();

    assert!(result.validation.accepted);
    assert_eq!(result.validation.calculated_weight, 40);
    assert!(result.transaction.transition_published);
    assert!(!result.transaction.persistence_required);
    assert_eq!(
        result
            .transaction
            .outcome
            .precheck
            .progress_fact
            .expect("accepted vote fact")
            .weight,
        40
    );
}

#[test]
fn transport_facts_require_published_admission() {
    use crate::pbft::service::PbftVoteAdmissionFacts;
    use crate::pbft::vote_progress::PbftVoteProgressIntent;

    let (_path, storage) = temp_storage("pbft_service_vote_transport_facts");
    let service = PbftService::restore(storage.clone(), config(0)).unwrap();
    let voter = voter_from_secret(&NODE_SECRET);
    let final_chain = final_chain_with_vote_validator(
        storage,
        voter,
        vrf::public_key_from_secret(&VRF_SECRET).unwrap(),
        5_000,
    );
    let vote = generated_vote_at_period(H256::repeat_byte(0x75), 12);
    let mut admission = service
        .admit_and_persist_verified_vote_with_final_chain(
            &final_chain,
            &vote.vote_rlp,
            vote_validation_request(true, 40),
            vote_event_flags(),
            vote_progress_context(80),
            &[],
        )
        .unwrap();
    let accepted = PbftVoteAdmissionFacts {
        accepted: true,
        mark_vote_known: true,
        gossip_vote: true,
        ..Default::default()
    };
    assert_eq!(admission.transport_facts(), accepted);

    admission.transaction.transition_published = false;
    assert_eq!(
        admission.transport_facts(),
        PbftVoteAdmissionFacts::default()
    );

    admission.transaction.transition_published = true;
    admission.validation.accepted = false;
    assert_eq!(
        admission.transport_facts(),
        PbftVoteAdmissionFacts {
            accepted: false,
            ..accepted
        }
    );

    let outcome = &mut admission.transaction.outcome;
    let add = outcome.add_outcome.as_mut().unwrap();
    add.inserted = false;
    add.duplicate_vote_hash = true;
    let plan = &mut outcome
        .execution
        .as_mut()
        .unwrap()
        .pipeline_step
        .progress_plan;
    plan.intents
        .retain(|intent| matches!(intent, PbftVoteProgressIntent::MarkKnown { .. }));

    let duplicate = PbftVoteAdmissionFacts {
        already_present: true,
        mark_vote_known: true,
        ..Default::default()
    };
    assert_eq!(admission.transport_facts(), duplicate);

    admission.transaction.outcome.execution = None;
    assert_eq!(
        admission.transport_facts(),
        PbftVoteAdmissionFacts {
            mark_vote_known: false,
            ..duplicate
        }
    );

    admission.transaction.outcome.add_outcome = None;
    assert_eq!(
        admission.transport_facts(),
        PbftVoteAdmissionFacts::default()
    );
}

#[test]
fn ordinary_vote_admission_does_not_resolve_slashing_accounts() {
    use std::cell::Cell;

    let (_path, storage) = temp_storage("pbft_service_vote_admission_lazy_slashing");
    let service = PbftService::restore(storage.clone(), config(0)).unwrap();
    let voter = voter_from_secret(&NODE_SECRET);
    let final_chain = final_chain_with_vote_validator(
        storage,
        voter,
        vrf::public_key_from_secret(&VRF_SECRET).unwrap(),
        5_000,
    );
    let vote = generated_vote_at_period(H256::repeat_byte(0x75), 12);
    let request = vote_validation_request(true, 40);
    let validation = service
        .validate_vote_bytes(&final_chain, &vote.vote_rlp, request)
        .unwrap();
    let resolver_called = Cell::new(false);

    let result = service
        .admit_validated_vote_with_slashing_resolver(
            &vote.vote_rlp,
            &validation,
            vote_event_flags(),
            vote_progress_context(80),
            None,
            || {
                resolver_called.set(true);
                anyhow::bail!("FINAL_CHAIN_ACCOUNT_SNAPSHOT_UNAVAILABLE")
            },
        )
        .unwrap();

    assert!(result.validation.accepted);
    assert!(result.transaction.transition_published);
    assert!(result.slashing_transaction_effect.is_none());
    assert!(!resolver_called.get());
}

#[test]
fn conflicting_vote_admission_resolves_slashing_accounts_exactly_once() {
    use std::cell::Cell;

    let (_path, storage) = temp_storage("pbft_service_vote_conflict_lazy_slashing");
    let service = PbftService::restore(storage.clone(), config(0)).unwrap();
    let voter = voter_from_secret(&NODE_SECRET);
    let final_chain = final_chain_with_vote_validator(
        storage,
        voter,
        vrf::public_key_from_secret(&VRF_SECRET).unwrap(),
        5_000,
    );
    let first = generated_vote_at_period(H256::repeat_byte(0x76), 12);
    let conflicting = generated_vote_at_period(H256::repeat_byte(0x77), 12);

    let initial = service
        .admit_and_persist_verified_vote_with_external_slashing_facts(
            &final_chain,
            &first.vote_rlp,
            vote_validation_request(true, 40),
            vote_event_flags(),
            vote_progress_context(80),
            &[],
        )
        .unwrap();
    assert!(initial.validation.accepted);

    let validation = service
        .validate_vote_bytes(
            &final_chain,
            &conflicting.vote_rlp,
            vote_validation_request(true, 40),
        )
        .unwrap();
    let resolver_calls = Cell::new(0_u32);
    let result = service
        .admit_validated_vote_with_slashing_resolver(
            &conflicting.vote_rlp,
            &validation,
            vote_event_flags(),
            vote_progress_context(80),
            None,
            || {
                resolver_calls.set(resolver_calls.get() + 1);
                Ok(vec![SlashingSubmitterFact {
                    wallet_index: 0,
                    nonce: U256::zero(),
                    balance: U256::from(1_000_000_u64),
                }])
            },
        )
        .unwrap();

    assert_eq!(resolver_calls.get(), 1);
    assert!(result.slashing_transaction_effect.is_some());
    let facts = result.transport_facts();
    assert!(!facts.accepted);
    assert!(!facts.already_present);
    assert!(!facts.gossip_vote);
    assert!(facts.mark_vote_known);
    assert!(facts.report_slashing);
}

#[test]
fn network_root_admits_an_ordinary_vote_without_slashing_account_facts() {
    let (_path, storage) = temp_storage("pbft_service_network_vote_admission");
    let service = PbftService::restore(storage.clone(), config(0)).unwrap();
    let voter = voter_from_secret(&NODE_SECRET);
    let final_chain = final_chain_with_vote_validator(
        storage,
        voter,
        vrf::public_key_from_secret(&VRF_SECRET).unwrap(),
        5_000,
    );
    let vote = generated_vote_at_period(H256::repeat_byte(0x76), 1);
    let unavailable_submitter = SlashingSubmitterIdentity {
        wallet_index: 0,
        address: [0x99; 20],
        nonce: U256::zero(),
        balance: U256::zero(),
    };

    let result = service
        .admit_network_verified_vote(&final_chain, &vote.vote_rlp, &[unavailable_submitter])
        .unwrap();

    assert!(result.validation.accepted);
    assert!(result.transaction.transition_published);
    assert!(result.slashing_transaction_effect.is_none());
}

#[test]
fn network_vote_with_wrong_vrf_key_records_rejection_without_weight() {
    let (_path, storage) = temp_storage("pbft_service_wrong_vote_vrf_key");
    let service = PbftService::restore(storage.clone(), config(0)).unwrap();
    let voter = voter_from_secret(&NODE_SECRET);
    let (other_key, _) = vrf::keypair_from_seed(&[0x21; 32]).unwrap();
    let final_chain = final_chain_with_vote_validator(storage, voter, other_key, 5_000);
    let vote = generated_vote_at_period(H256::repeat_byte(0x76), 1);

    let result = service
        .admit_network_verified_vote(&final_chain, &vote.vote_rlp, &[])
        .unwrap();

    assert_eq!(
        result.validation.status,
        PbftVoteValidationStatus::InvalidVrfProof
    );
    assert!(result.validation.signature_valid);
    assert!(!result.validation.vrf_valid);
    assert!(!result.validation.weight_calculated);
    assert!(result.transaction.outcome.replay.inserted);
    assert!(result.transaction.outcome.storage_vote.is_none());
}

#[test]
fn vote_packet_report_preserves_bundle_bytes_and_slashing_cancellation() {
    use crate::NetworkConsensusPacketRequest;

    let (_, storage) = temp_storage("pbft_service_vote_packet_report");
    let mut configuration = config(0);
    configuration.committee_size = 10;
    let service = PbftService::restore(storage.clone(), configuration).unwrap();
    let network = service.network_service();
    let secrets = [NODE_SECRET, [0x39; 32]];
    let vrf_key = vrf::public_key_from_secret(&VRF_SECRET).unwrap();
    let validators = secrets.map(|secret| (voter_from_secret(&secret), vrf_key, 5_000));
    let chain = final_chain_with_vote_validators_and_delay(storage, &validators, 0);
    let vote = |secret, block_hash| {
        generate_pbft_vote(PbftVoteGenerationInput {
            block_hash,
            ..vote_input(PbftVoteType::Cert, 3, secret, 1)
        })
        .unwrap()
        .vote_rlp
    };
    let bundle = |votes: &[Vec<u8>]| {
        let mut packet = RlpStream::new_list(1);
        packet.append_raw(&super::sync_support::optimized_cert_bundle(votes), 1);
        packet.out().to_vec()
    };
    let block = H256::repeat_byte(0x73);
    let first = vote(secrets[0], block);
    let second = vote(secrets[1], block);
    let mut single = RlpStream::new_list(2);
    single.append_raw(&first, 1);
    single.append_empty_data();
    let single = single.out();
    let mut request = NetworkConsensusPacketRequest {
        transport_lane: 6,
        peer_id: [0x71; 64],
        peer_pbft_chain_size: 0,
        source_payload_id: 71,
        packet_rlp: single.as_ref(),
        current_period: 1,
        current_round: 1,
        current_step: 3,
        max_future_period_delta: 2,
        max_future_round_delta: 2,
        max_future_step_delta: 2,
        validate_max_round_step: true,
        can_request_pbft_sync: false,
        can_request_next_votes_sync: false,
    };
    let report = network
        .ingest_pbft_vote_packet(&service, &chain, request.clone(), &[])
        .unwrap();
    assert_eq!(report.accepted_count, 1);
    assert_eq!(report.egress_payload_bytes, single.as_ref());
    assert_eq!(report.peer_pbft_chain_size, None);
    let duplicate = network
        .ingest_pbft_vote_packet(&service, &chain, request.clone(), &[])
        .unwrap();
    assert_eq!(duplicate.duplicate_count, 1);
    assert!(duplicate.egress_payload_bytes.is_empty());

    request.source_payload_id += 1;
    let mixed_bundle = bundle(&[first, second.clone()]);
    request.packet_rlp = &mixed_bundle;
    let report = network
        .ingest_pbft_votes_bundle_packet(&service, &chain, request.clone(), &[])
        .unwrap();
    assert_eq!(report.status, 0);
    assert_eq!(report.accepted_count, 1);
    assert_eq!(report.duplicate_count, 1);
    assert_eq!(report.rejected_count, 0);
    assert_eq!(report.egress_payload_bytes, bundle(&[second]));

    let conflict_block = H256::repeat_byte(0x74);
    request.source_payload_id += 1;
    let conflicts = secrets.map(|secret| vote(secret, conflict_block));
    let conflicting_bundle = bundle(&conflicts);
    request.packet_rlp = &conflicting_bundle;
    let report = network
        .ingest_pbft_votes_bundle_packet(&service, &chain, request, &[])
        .unwrap();
    assert_eq!(report.accepted_count, 0);
    assert_eq!(report.duplicate_count, 0);
    assert_eq!(report.rejected_count, 2);
    assert!(report.egress_payload_bytes.is_empty());
    assert_eq!(report.slashing_transactions.len(), 1);
    assert_eq!(
        report.slashing_transactions[0].status,
        crate::DoubleVotingProofPlanStatus::NoFundedSubmitter
    );
    let first_conflict = service
        .admit_network_verified_vote(&chain, &conflicts[0], &[])
        .unwrap();
    assert_eq!(
        report.slashing_transactions.first(),
        first_conflict.slashing_transaction_effect.as_ref()
    );
}

#[test]
fn composed_vote_admission_rejects_zero_stake() {
    let (_path, storage) = temp_storage("pbft_service_vote_admission_zero_stake");
    let service = PbftService::restore(storage.clone(), config(0)).unwrap();
    let voter = voter_from_secret(&NODE_SECRET);
    let final_chain = final_chain_with_vote_validator(
        storage,
        voter,
        vrf::public_key_from_secret(&VRF_SECRET).unwrap(),
        500,
    );
    let vote = generated_vote_at_period(H256::repeat_byte(0x74), 1);

    let result = service
        .admit_and_persist_verified_vote_with_final_chain(
            &final_chain,
            &vote.vote_rlp,
            vote_validation_request(false, 0),
            vote_event_flags(),
            vote_progress_context(80),
            &[],
        )
        .unwrap();

    assert_eq!(
        result.validation.status,
        PbftVoteValidationStatus::ZeroStake
    );
    assert!(result.transaction.transition_published);
    assert!(!result.transaction.persistence_required);
    assert!(result.transaction.outcome.add_outcome.is_none());
    assert!(
        service
            .verified_votes()
            .lock()
            .unwrap()
            .replay_contains(vote.vote_hash)
    );
}

#[test]
fn composed_vote_validation_marks_replay_once() {
    let (_path, storage) = temp_storage("pbft_service_vote_validation_replay");
    let service = PbftService::restore(storage.clone(), config(0)).unwrap();
    let voter = voter_from_secret(&NODE_SECRET);
    let final_chain = final_chain_with_vote_validator(
        storage,
        voter,
        vrf::public_key_from_secret(&VRF_SECRET).unwrap(),
        5_000,
    );
    let vote = generated_vote_at_period(H256::repeat_byte(0x71), 1);

    let (first, first_replay, weighted_vote_rlp) = service
        .validate_verified_vote_with_final_chain(
            &final_chain,
            &vote.vote_rlp,
            vote_validation_request(false, 0),
        )
        .unwrap();
    assert_eq!(first.status, PbftVoteValidationStatus::Valid);
    assert!(first.accepted && first.weight_calculated && first.calculated_weight > 0);
    assert_eq!(
        weighted_vote_rlp,
        Some(
            build_weighted_pbft_vote_payload(&vote.vote_rlp, first.calculated_weight)
                .unwrap()
                .vote_rlp
        )
    );
    assert!(first_replay.should_mark);
    assert!(first_replay.inserted);
    assert!(!first_replay.already_present);

    let (_, repeated_replay, _) = service
        .validate_verified_vote_with_final_chain(
            &final_chain,
            &vote.vote_rlp,
            vote_validation_request(false, 0),
        )
        .unwrap();
    assert!(!repeated_replay.inserted);
    assert!(repeated_replay.already_present);
}

#[test]
fn composed_vote_validation_malformed_canonical_rlp_no_replay_mark() {
    let (_path, storage) = temp_storage("pbft_service_vote_validation_malformed_no_replay");
    let service = PbftService::restore(storage.clone(), config(0)).unwrap();
    let voter = voter_from_secret(&NODE_SECRET);
    let final_chain = final_chain_with_vote_validator(
        storage,
        voter,
        vrf::public_key_from_secret(&VRF_SECRET).unwrap(),
        5_000,
    );

    let malformed = vec![0x01, 0x02, 0x03];
    let (first, first_replay, weighted_vote_rlp) = service
        .validate_verified_vote_with_final_chain(
            &final_chain,
            &malformed,
            vote_validation_request(false, 0),
        )
        .unwrap();
    assert_eq!(first.status, PbftVoteValidationStatus::InvalidVoteType);
    assert_eq!(first.error_code, "PBFT_CANONICAL_VOTE_MALFORMED_RLP");
    assert!(!first.mark_validated_replay);
    assert!(!first_replay.should_mark);
    assert!(!first_replay.inserted);
    assert!(!first_replay.already_present);
    assert!(weighted_vote_rlp.is_none());

    let (_, second_replay, _) = service
        .validate_verified_vote_with_final_chain(
            &final_chain,
            &malformed,
            vote_validation_request(false, 0),
        )
        .unwrap();
    assert!(!second_replay.should_mark);
    assert!(!second_replay.inserted);
    assert!(!second_replay.already_present);
}

#[test]
fn composed_vote_validation_invalid_signature_replay_marked_once() {
    let (_path, storage) = temp_storage("pbft_service_vote_validation_invalid_signature_replay");
    let service = PbftService::restore(storage.clone(), config(0)).unwrap();
    let voter = voter_from_secret(&NODE_SECRET);
    let final_chain = final_chain_with_vote_validator(
        storage,
        voter,
        vrf::public_key_from_secret(&VRF_SECRET).unwrap(),
        5_000,
    );

    let invalid_signature = invalid_signature_vote(H256::repeat_byte(0x73), 1);
    let (first, first_replay, weighted_vote_rlp) = service
        .validate_verified_vote_with_final_chain(
            &final_chain,
            &invalid_signature,
            vote_validation_request(false, 0),
        )
        .unwrap();
    assert_eq!(first.status, PbftVoteValidationStatus::InvalidSignature);
    assert_eq!(first.error_code, "PBFT_VOTE_VALIDATION_INVALID_SIGNATURE");
    assert!(first.mark_validated_replay);
    assert!(first_replay.should_mark);
    assert!(first_replay.inserted);
    assert!(!first_replay.already_present);
    assert!(weighted_vote_rlp.is_none());

    let (_, second_replay, _) = service
        .validate_verified_vote_with_final_chain(
            &final_chain,
            &invalid_signature,
            vote_validation_request(false, 0),
        )
        .unwrap();
    assert!(second_replay.should_mark);
    assert!(!second_replay.inserted);
    assert!(second_replay.already_present);
}

#[test]
fn composed_vote_validation_stops_after_zero_voter_stake() {
    let (_path, storage) = temp_storage("pbft_service_vote_validation_zero_stake");
    let service = PbftService::restore(storage.clone(), config(0)).unwrap();
    let voter = voter_from_secret(&NODE_SECRET);
    let final_chain = final_chain_with_vote_validator(
        storage,
        voter,
        vrf::public_key_from_secret(&VRF_SECRET).unwrap(),
        500,
    );
    let vote = generated_vote_at_period(H256::repeat_byte(0x72), 1);

    let (validation, replay, weighted_vote_rlp) = service
        .validate_verified_vote_with_final_chain(
            &final_chain,
            &vote.vote_rlp,
            vote_validation_request(false, 0),
        )
        .unwrap();

    assert_eq!(validation.status, PbftVoteValidationStatus::ZeroStake);
    assert!(validation.rejected);
    assert!(!validation.vrf_valid);
    assert!(!validation.weight_calculated);
    assert!(weighted_vote_rlp.is_none());
    assert!(replay.inserted);
}
