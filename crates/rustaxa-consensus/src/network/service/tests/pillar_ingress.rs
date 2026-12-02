//! Checks pillar admission outcomes, cancellation, and peer reports.

use super::*;

#[test]
fn pillar_vote_ingress_releases_source_known_only_after_acceptance() {
    let mut api = ConsensusNetworkApi::new();
    let vote = signed_pillar_vote(0x41, 11, 90);
    let vote_rlp = vote.encode_rlp();
    let decision = api.ingest_pillar_vote_bundle(pillar_vote_context(), vec![vote_rlp.clone()]);

    assert_eq!(decision.len(), 1);
    assert_eq!(decision[0].status, NETWORK_INGRESS_STATUS_ACCEPTED);
    let application = api.drain_work(6, 10);
    assert_eq!(application.effects.len(), 1);
    assert_eq!(
        application.effects[0].kind,
        NETWORK_EFFECT_KIND_RECORD_CONSENSUS_OBJECT
    );
    assert_eq!(
        application.effects[0].object_kind,
        NETWORK_OBJECT_KIND_PILLAR_VOTE
    );
    assert_eq!(application.effects[0].payload_bytes, vote_rlp);
    assert_eq!(
        application.effects[0].effect_id,
        decision[0].application_effect_id
    );

    let mut accepted = effect_result(&application.effects[0], NETWORK_EFFECT_RESULT_STATUS_OK);
    accepted.admission_accepted = true;
    assert_eq!(
        api.report_effect_results(vec![accepted]).status,
        NETWORK_EFFECT_ACK_STATUS_ACCEPTED
    );
    let follow_ups = api.drain_work(6, 10);
    assert_eq!(follow_ups.effects.len(), 1);
    assert_eq!(
        follow_ups.effects[0].kind,
        NETWORK_EFFECT_KIND_MARK_PEER_KNOWN
    );
}

#[test]
fn pillar_vote_bundle_preflight_is_atomic_for_malformed_and_duplicate_members() {
    let mut api = ConsensusNetworkApi::new();
    let vote = signed_pillar_vote(0x42, 11, 91).encode_rlp();

    let malformed =
        api.ingest_pillar_vote_bundle(pillar_vote_context(), vec![vote.clone(), vec![0x7f]]);
    assert_eq!(malformed.len(), 2);
    assert!(malformed.iter().all(|decision| {
        decision.status == NETWORK_INGRESS_STATUS_PILLAR_VOTE_INVALID_RLP
            && decision.application_effect_id == 0
    }));
    assert!(api.drain_work(6, 10).effects.is_empty());

    let duplicate = api.ingest_pillar_vote_bundle(pillar_vote_context(), vec![vote.clone(), vote]);
    assert_eq!(duplicate.len(), 2);
    assert!(duplicate.iter().all(|decision| {
        decision.status == NETWORK_INGRESS_STATUS_PILLAR_VOTE_INVALID_CONTEXT
            && decision.application_effect_id == 0
    }));
    assert!(api.drain_work(6, 10).effects.is_empty());
}

#[test]
fn pillar_vote_bundle_marks_only_newly_accepted_members_and_never_gossips() {
    let mut api = ConsensusNetworkApi::new();
    let decisions = api.ingest_pillar_vote_bundle(
        pillar_vote_context(),
        vec![
            signed_pillar_vote(0x43, 11, 92).encode_rlp(),
            signed_pillar_vote(0x44, 12, 93).encode_rlp(),
        ],
    );
    assert_eq!(decisions.len(), 2);
    let applications = api.drain_work(6, 10);
    assert_eq!(applications.effects.len(), 2);
    let mut accepted = effect_result(&applications.effects[0], NETWORK_EFFECT_RESULT_STATUS_OK);
    accepted.admission_accepted = true;
    let mut duplicate = effect_result(&applications.effects[1], NETWORK_EFFECT_RESULT_STATUS_OK);
    duplicate.admission_already_present = true;
    assert_eq!(
        api.report_effect_results(vec![accepted, duplicate]).status,
        NETWORK_EFFECT_ACK_STATUS_ACCEPTED
    );

    let follow_ups = api.drain_work(6, 10);
    assert_eq!(follow_ups.effects.len(), 1);
    assert_eq!(
        follow_ups.effects[0].kind,
        NETWORK_EFFECT_KIND_MARK_PEER_KNOWN
    );
}

#[test]
fn pillar_packet_report_keeps_first_error_and_classifies_later_malformed_vote() {
    let mut api = ConsensusNetworkApi::new();
    let valid = signed_pillar_vote(0x42, 11, 91).encode_rlp();
    let accepted = api.ingest_pillar_vote(pillar_vote_context(), valid.clone());
    let malformed = api.ingest_pillar_vote(pillar_vote_context(), vec![0x7f]);
    let invalid = api
        .ingest_pillar_vote_bundle(pillar_vote_context(), vec![valid.clone(), valid.clone()])
        .remove(0);
    let report = NetworkVotePacketReport::from_pillar(vec![
        NetworkPillarVoteAdmissionOutcome {
            decision: invalid.clone(),
            admission: None,
        },
        NetworkPillarVoteAdmissionOutcome {
            decision: malformed,
            admission: None,
        },
        NetworkPillarVoteAdmissionOutcome {
            decision: accepted.clone(),
            admission: Some(pillar_admission(&valid, true, false)),
        },
        NetworkPillarVoteAdmissionOutcome {
            decision: accepted,
            admission: Some(pillar_admission(&valid, false, true)),
        },
    ]);
    assert_eq!(report.status, invalid.status);
    assert_eq!(report.error_code, invalid.error_code);
    assert!(report.malicious);
    assert_eq!(report.queued_effect_count, 2);
    assert_eq!(
        (
            report.accepted_count,
            report.duplicate_count,
            report.rejected_count
        ),
        (1, 1, 2)
    );
    assert!(report.slashing_transactions.is_empty());
}

#[test]
fn composed_pillar_bundle_returns_terminal_member_admission_facts() {
    let api = Arc::new(Mutex::new(ConsensusNetworkApi::with_pillar_schedule(
        10, 10,
    )));
    let votes = vec![
        signed_pillar_vote(0x53, 11, 102).encode_rlp(),
        signed_pillar_vote(0x54, 12, 103).encode_rlp(),
    ];
    let mut member = 0usize;
    let outcomes = ConsensusNetworkService::ingest_and_admit_pillar_vote_bundle_with(
        &api,
        pillar_vote_context(),
        votes.clone(),
        |vote_rlp| {
            let result = pillar_admission(vote_rlp, member == 0, member == 1);
            member += 1;
            Ok(result)
        },
    )
    .unwrap();

    assert_eq!(outcomes.len(), 2);
    assert!(outcomes.iter().all(|outcome| {
        outcome.decision.application_effect_id == 0 && outcome.admission.is_some()
    }));
    let first = outcomes[0].admission.as_ref().unwrap();
    assert!(first.accepted);
    assert!(!first.duplicate);
    assert_eq!(
        first.vote_hash,
        inspect_pillar_vote_from_rlp(&votes[0]).unwrap().vote_hash.0
    );
    let second = outcomes[1].admission.as_ref().unwrap();
    assert!(!second.accepted);
    assert!(second.duplicate);
    assert_eq!(second.status, 0);
}

#[test]
fn composed_pillar_bundle_member_failure_cancels_all_operation_follow_ups() {
    let api = Arc::new(Mutex::new(ConsensusNetworkApi::with_pillar_schedule(
        10, 10,
    )));
    let votes = vec![
        signed_pillar_vote(0x55, 11, 104).encode_rlp(),
        signed_pillar_vote(0x56, 12, 105).encode_rlp(),
        signed_pillar_vote(0x57, 13, 106).encode_rlp(),
    ];
    let mut member = 0usize;
    let error = ConsensusNetworkService::ingest_and_admit_pillar_vote_bundle_with(
        &api,
        pillar_vote_context(),
        votes,
        |vote_rlp| {
            let index = member;
            member += 1;
            if index == 1 {
                return Err(anyhow!("INJECTED_PILLAR_ADMISSION_FAILURE"));
            }
            Ok(pillar_admission(vote_rlp, true, false))
        },
    )
    .expect_err("second native admission fails");
    assert_eq!(error.to_string(), "INJECTED_PILLAR_ADMISSION_FAILURE");

    {
        let mut locked_api = api.lock().unwrap();
        assert!(locked_api.pending_pillar_vote_admissions.is_empty());
        let remaining = locked_api.drain_work(6, 10).effects;
        assert!(remaining.iter().all(|effect| {
            effect.kind != NETWORK_EFFECT_KIND_RECORD_CONSENSUS_OBJECT
                || effect.object_kind != NETWORK_OBJECT_KIND_PILLAR_VOTE
        }));
        assert!(remaining.is_empty());
    }

    let next = signed_pillar_vote(0x58, 14, 107).encode_rlp();
    let outcomes = ConsensusNetworkService::ingest_and_admit_pillar_vote_bundle_with(
        &api,
        pillar_vote_context(),
        vec![next.clone()],
        |vote_rlp| Ok(pillar_admission(vote_rlp, true, false)),
    )
    .expect("the next packet on the lane remains serviceable");
    assert_eq!(outcomes.len(), 1);
    let follow_ups = api.lock().unwrap().drain_work(6, 10).effects;
    assert_eq!(follow_ups.len(), 1);
    assert!(follow_ups.iter().all(|effect| {
        effect.object_hash
            == inspect_pillar_vote_from_rlp(&next)
                .unwrap()
                .vote_hash
                .to_fixed_bytes()
    }));
}

#[test]
fn preactivation_pillar_bundle_queues_report_then_disconnect() {
    let mut api = ConsensusNetworkApi::with_pillar_schedule(20, 10);
    let decisions = api.ingest_pillar_vote_bundle(
        pillar_vote_context(),
        vec![
            signed_pillar_vote(0x59, 21, 108).encode_rlp(),
            signed_pillar_vote(0x5a, 19, 109).encode_rlp(),
        ],
    );
    assert_eq!(decisions.len(), 2);
    assert_eq!(
        decisions[0].status,
        NETWORK_INGRESS_STATUS_PILLAR_VOTE_INVALID_CONTEXT
    );
    assert_eq!(decisions[0].application_effect_id, 0);
    assert_eq!(decisions[0].queued_effect_count, 2);
    assert_eq!(decisions[1].queued_effect_count, 0);

    let report = api.drain_work(6, 10);
    assert_eq!(report.effects.len(), 1);
    assert_eq!(report.effects[0].kind, NETWORK_EFFECT_KIND_REPORT_PEER);
    assert_eq!(report.effects[0].period, 19);
    assert_eq!(
        report.effects[0].object_hash,
        inspect_pillar_vote_from_rlp(&signed_pillar_vote(0x5a, 19, 109).encode_rlp())
            .unwrap()
            .vote_hash
            .to_fixed_bytes()
    );
    assert_eq!(
        report.effects[0].reason_code,
        NETWORK_REASON_PREACTIVATION_PILLAR_VOTE
    );
    let accepted = effect_result(&report.effects[0], NETWORK_EFFECT_RESULT_STATUS_OK);
    assert_eq!(
        api.report_effect_results(vec![accepted]).status,
        NETWORK_EFFECT_ACK_STATUS_ACCEPTED
    );
    let disconnect = api.drain_work(6, 10);
    assert_eq!(disconnect.effects.len(), 1);
    assert_eq!(
        disconnect.effects[0].kind,
        NETWORK_EFFECT_KIND_DISCONNECT_PEER
    );
}

#[test]
fn failed_pillar_vote_admission_clears_context_without_follow_ups() {
    let mut api = ConsensusNetworkApi::new();
    api.ingest_pillar_vote_bundle(
        pillar_vote_context(),
        vec![signed_pillar_vote(0x45, 11, 94).encode_rlp()],
    );
    let application = api.drain_work(6, 1);
    assert_eq!(application.effects.len(), 1);
    assert_eq!(
        api.report_effect_results(vec![effect_result(
            &application.effects[0],
            NETWORK_EFFECT_RESULT_STATUS_FAILED,
        )])
        .status,
        NETWORK_EFFECT_ACK_STATUS_ACCEPTED
    );
    assert!(api.drain_work(6, 10).effects.is_empty());
}
