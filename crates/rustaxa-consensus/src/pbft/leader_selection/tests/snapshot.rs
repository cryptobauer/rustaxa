//! Checks that stale validation reports cannot publish partial validity updates.

use super::*;

#[test]
fn prepare_empty_and_deterministically_fingerprints_sorted_candidates() {
    let (service, _storage) = test_service("prepare_order");
    let empty = service.prepare_leader_selection(12, 2).unwrap();
    assert_eq!(empty.status, PbftLeaderSelectionStatus::NoCandidates);
    assert!(empty.candidates.is_empty());
    let empty_result = service
        .finish_leader_selection(finish_request(&empty, Vec::new()))
        .unwrap();
    assert_eq!(empty_result.status, PbftLeaderSelectionStatus::NoCandidates);

    insert_proposal_vote(&service, [0x41; 32], NODE_SECRET_TWO, 2);
    insert_proposal_vote(&service, [0x42; 32], NODE_SECRET, 3);
    insert_proposed_block(&service, [0x41; 32], [0x51; 32], vec![0x41, 0x01]);
    insert_proposed_block(&service, [0x42; 32], [0x52; 32], vec![0x42, 0x02]);
    let first = service.prepare_leader_selection(12, 2).unwrap();
    let second = service.prepare_leader_selection(12, 2).unwrap();
    assert_eq!(first.snapshot_fingerprint, second.snapshot_fingerprint);
    assert_eq!(first.candidates.len(), 2);
    assert!(first.candidates[0].vote_hash < first.candidates[1].vote_hash);
    assert!(
        first
            .candidates
            .iter()
            .all(|candidate| candidate.needs_external_validation)
    );
}

#[test]
fn prepare_preserves_missing_already_valid_and_in_chain_states() {
    let (service, storage) = test_service("prepare_states");
    let missing_vote = insert_proposal_vote(&service, [0x43; 32], NODE_SECRET, 2);
    let valid_vote = insert_proposal_vote(&service, [0x44; 32], NODE_SECRET_TWO, 2);
    insert_proposed_block(&service, [0x44; 32], [0x54; 32], vec![0x44]);
    service
        .proposed_blocks()
        .write()
        .unwrap()
        .mark_valid(12, H256::from([0x44; 32]))
        .unwrap();
    let in_chain_vote = insert_proposal_vote(&service, [0x45; 32], [0x52; 32], 2);
    insert_proposed_block(&service, [0x45; 32], [0x55; 32], vec![0x45]);
    storage
        .period()
        .write_pbft_period(H256::from([0x45; 32]), 12)
        .unwrap();

    let snapshot = service.prepare_leader_selection(12, 2).unwrap();
    let missing = snapshot
        .candidates
        .iter()
        .find(|candidate| candidate.vote_hash == missing_vote)
        .unwrap();
    assert!(!missing.proposed_block_found);
    assert!(!missing.needs_external_validation);
    let valid = snapshot
        .candidates
        .iter()
        .find(|candidate| candidate.vote_hash == valid_vote)
        .unwrap();
    assert!(valid.proposed_block_is_valid);
    assert!(!valid.needs_external_validation);
    let in_chain = snapshot
        .candidates
        .iter()
        .find(|candidate| candidate.vote_hash == in_chain_vote)
        .unwrap();
    assert!(in_chain.block_in_chain);
    assert!(!in_chain.needs_external_validation);

    let result = service
        .finish_leader_selection(finish_request(&snapshot, Vec::new()))
        .unwrap();
    assert_eq!(result.status, PbftLeaderSelectionStatus::Selected);
    assert_eq!(result.selected_vote.hash, valid_vote);
}

#[test]
fn finish_accepts_or_rejects_without_extra_materialization_reads() {
    let (accepted_service, _storage) = test_service("finish_accepted");
    insert_proposal_vote(&accepted_service, [0x46; 32], NODE_SECRET, 4);
    insert_proposed_block(&accepted_service, [0x46; 32], [0x56; 32], vec![0x46, 0x99]);
    let snapshot = accepted_service.prepare_leader_selection(12, 2).unwrap();
    let result = accepted_service
        .finish_leader_selection(finish_request(
            &snapshot,
            vec![validation(
                &snapshot.candidates[0],
                PbftLeaderCandidateValidationStatus::Validated,
            )],
        ))
        .unwrap();
    assert_eq!(result.status, PbftLeaderSelectionStatus::Selected);
    assert!(result.selected);
    assert_eq!(result.selected_vote.hash, snapshot.candidates[0].vote_hash);
    assert_eq!(result.selected_block_rlp, vec![0x46, 0x99]);
    assert!(
        accepted_service
            .proposed_blocks()
            .read()
            .unwrap()
            .get(12, H256::from([0x46; 32]))
            .unwrap()
            .is_valid
    );

    let (rejected_service, _storage) = test_service("finish_rejected");
    insert_proposal_vote(&rejected_service, [0x47; 32], NODE_SECRET, 4);
    insert_proposed_block(&rejected_service, [0x47; 32], [0x57; 32], vec![0x47]);
    let snapshot = rejected_service.prepare_leader_selection(12, 2).unwrap();
    let result = rejected_service
        .finish_leader_selection(finish_request(
            &snapshot,
            vec![validation(
                &snapshot.candidates[0],
                PbftLeaderCandidateValidationStatus::Rejected,
            )],
        ))
        .unwrap();
    assert_eq!(result.status, PbftLeaderSelectionStatus::NoEligible);
    assert!(!result.selected);
    assert!(
        !rejected_service
            .proposed_blocks()
            .read()
            .unwrap()
            .get(12, H256::from([0x47; 32]))
            .unwrap()
            .is_valid
    );
}

#[test]
fn finish_publishes_the_complete_prevalidated_command_set() {
    let (service, _storage) = test_service("finish_complete_publication");
    insert_proposal_vote(&service, [0x61; 32], NODE_SECRET, 4);
    insert_proposal_vote(&service, [0x62; 32], NODE_SECRET_TWO, 3);
    insert_proposed_block(&service, [0x61; 32], [0x71; 32], vec![0x61]);
    insert_proposed_block(&service, [0x62; 32], [0x72; 32], vec![0x62]);
    let snapshot = service.prepare_leader_selection(12, 2).unwrap();
    let validations = snapshot
        .candidates
        .iter()
        .map(|candidate| validation(candidate, PbftLeaderCandidateValidationStatus::Validated))
        .collect();

    let result = service
        .finish_leader_selection(finish_request(&snapshot, validations))
        .unwrap();
    assert_eq!(result.status, PbftLeaderSelectionStatus::Selected);
    let proposed = service.proposed_blocks().read().unwrap();
    assert!(proposed.get(12, H256::from([0x61; 32])).unwrap().is_valid);
    assert!(proposed.get(12, H256::from([0x62; 32])).unwrap().is_valid);
}

#[test]
fn finish_rejects_invalid_reports_without_marking_valid() {
    let (service, _storage) = test_service("invalid_reports");
    insert_proposal_vote(&service, [0x48; 32], NODE_SECRET, 3);
    insert_proposed_block(&service, [0x48; 32], [0x58; 32], vec![0x48]);
    let snapshot = service.prepare_leader_selection(12, 2).unwrap();
    let candidate = &snapshot.candidates[0];
    let invalid_cases = vec![
        Vec::new(),
        vec![validation(
            candidate,
            PbftLeaderCandidateValidationStatus::Invalid,
        )],
        vec![
            validation(candidate, PbftLeaderCandidateValidationStatus::Validated),
            validation(candidate, PbftLeaderCandidateValidationStatus::Validated),
        ],
        vec![PbftLeaderCandidateValidation {
            vote_hash: candidate.vote_hash,
            block_hash: H256::from([0x99; 32]),
            status: PbftLeaderCandidateValidationStatus::Validated,
        }],
        vec![PbftLeaderCandidateValidation {
            vote_hash: H256::from([0x98; 32]),
            block_hash: candidate.block_hash,
            status: PbftLeaderCandidateValidationStatus::Validated,
        }],
    ];
    for validations in invalid_cases {
        let result = service
            .finish_leader_selection(finish_request(&snapshot, validations))
            .unwrap();
        assert_eq!(
            result.status,
            PbftLeaderSelectionStatus::InvalidValidationReport
        );
        assert!(
            !service
                .proposed_blocks()
                .read()
                .unwrap()
                .get(12, H256::from([0x48; 32]))
                .unwrap()
                .is_valid
        );
    }
}

#[test]
fn finish_detects_vote_proposed_and_chain_staleness_without_mutation() {
    for scenario in ["vote", "proposed", "chain"] {
        let (service, storage) = test_service(&format!("stale_{scenario}"));
        insert_proposal_vote(&service, [0x49; 32], NODE_SECRET, 3);
        insert_proposed_block(&service, [0x49; 32], [0x59; 32], vec![0x49]);
        let snapshot = service.prepare_leader_selection(12, 2).unwrap();
        match scenario {
            "vote" => {
                insert_proposal_vote(&service, [0x4A; 32], NODE_SECRET_TWO, 2);
            }
            "proposed" => {
                let mut proposed = service.proposed_blocks().write().unwrap();
                proposed.cleanup_before(13);
                assert!(proposed.push(
                    12,
                    H256::from([0x49; 32]),
                    H256::from([0x5A; 32]),
                    vec![0x49, 0x01],
                ));
            }
            "chain" => storage
                .period()
                .write_pbft_period(H256::from([0x49; 32]), 12)
                .unwrap(),
            _ => unreachable!(),
        }
        let result = service
            .finish_leader_selection(finish_request(
                &snapshot,
                vec![validation(
                    &snapshot.candidates[0],
                    PbftLeaderCandidateValidationStatus::Validated,
                )],
            ))
            .unwrap();
        assert_eq!(result.status, PbftLeaderSelectionStatus::StaleSnapshot);
        assert!(
            !service
                .proposed_blocks()
                .read()
                .unwrap()
                .get(12, H256::from([0x49; 32]))
                .unwrap()
                .is_valid
        );
    }
}

#[test]
fn prepare_serializes_finalized_membership_storage_with_manager_domain() {
    let (service, storage) = test_service("manager_membership_serialization");
    let service = Arc::new(service);
    let vote_hash = insert_proposal_vote(&service, [0x4B; 32], NODE_SECRET, 3);
    insert_proposed_block(&service, [0x4B; 32], [0x5B; 32], vec![0x4B]);
    let worker_service = service.clone();
    let manager = service.manager_state();
    let (started_tx, started_rx) = mpsc::channel();
    let (result_tx, result_rx) = mpsc::channel();
    let worker = thread::spawn(move || {
        started_tx.send(()).unwrap();
        result_tx
            .send(worker_service.prepare_leader_selection(12, 2))
            .unwrap();
    });
    started_rx.recv().unwrap();
    assert!(
        result_rx.recv_timeout(Duration::from_millis(50)).is_err(),
        "leader snapshot must wait behind the manager-owned finalization domain"
    );
    storage
        .period()
        .write_pbft_period(H256::from([0x4B; 32]), 12)
        .unwrap();
    drop(manager);

    let snapshot = result_rx.recv().unwrap().unwrap();
    worker.join().unwrap();
    let candidate = snapshot
        .candidates
        .iter()
        .find(|candidate| candidate.vote_hash == vote_hash)
        .unwrap();
    assert!(candidate.block_in_chain);
    assert!(!candidate.needs_external_validation);
}
