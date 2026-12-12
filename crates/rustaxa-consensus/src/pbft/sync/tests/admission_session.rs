//! Checks the pending operation across a FinalChain wait and retry.

use super::*;

fn admission_initial(pillar_votes_required: bool) -> PbftSyncAdmissionInitialFact {
    PbftSyncAdmissionInitialFact {
        block_period: 10,
        block_prev_hash: hash(9),
        chain_last_hash: hash(9),
        chain_last_period: 9,
        block_in_chain: false,
        candidate_final_chain_hash: H256::zero(),
        reward_vote_hashes: Vec::new(),
        dag_transaction_hashes: vec![hash(1)],
        period_data_transaction_hashes: vec![hash(1)],
        extra_data_required: pillar_votes_required,
        extra_data_present: pillar_votes_required,
        extra_data_pillar_block_hash_present: pillar_votes_required,
        pillar_votes_required,
        pillar_votes_present: pillar_votes_required,
        previous_cert_votes_present: true,
        previous_cert_first_vote_has_weight: false,
    }
}

#[test]
fn admission_session_owns_full_accepted_check_order() {
    let mut initial = admission_initial(true);
    initial.reward_vote_hashes = vec![hash(21), hash(22)];
    let mut session = create_pbft_sync_admission_session(initial);
    let expected = [
        PbftSyncProcessRuntimeNextCheck::ValidateFinalChainHash,
        PbftSyncProcessRuntimeNextCheck::CheckRewardVotes,
        PbftSyncProcessRuntimeNextCheck::ValidateCertVotes,
        PbftSyncProcessRuntimeNextCheck::CheckTransactions,
        PbftSyncProcessRuntimeNextCheck::ValidatePillarVotes,
    ];

    for check in expected {
        let step = next_pbft_sync_admission_session(&session);
        assert_eq!(step.status, PbftSyncAdmissionSessionStatus::Active);
        assert_eq!(step.next_check, check);
        if check == PbftSyncProcessRuntimeNextCheck::CheckRewardVotes {
            assert_eq!(
                pbft_sync_admission_reward_request(&session),
                Some((step.cursor, 10, vec![hash(21), hash(22)]))
            );
        }
        if check == PbftSyncProcessRuntimeNextCheck::CheckTransactions {
            report_pbft_sync_admission_transactions(
                &mut session,
                step.cursor,
                PbftSyncAdmissionTransactionReport {
                    missing_transaction_hashes: Vec::new(),
                    finalized_transaction_hashes: Vec::new(),
                    contains_finalized_transactions: false,
                },
            );
        } else {
            report_pbft_sync_admission_status(
                &mut session,
                step.cursor,
                check,
                PbftSyncRuntimeFinalChainHashStatus::Valid,
                PbftSyncFactStatus::Valid,
            );
        }
    }

    let accepted = next_pbft_sync_admission_session(&session);
    assert_eq!(accepted.status, PbftSyncAdmissionSessionStatus::Accepted);
    assert!(accepted.complete);
    assert!(accepted.plan.accept_period_data);
    assert!(accepted.plan.replace_previous_block_cert_votes);
}

#[test]
fn admission_session_omits_optional_pillar_check_and_rejects_wrong_report() {
    let mut session = create_pbft_sync_admission_session(admission_initial(false));
    let first = next_pbft_sync_admission_session(&session);
    let failed = report_pbft_sync_admission_status(
        &mut session,
        first.cursor,
        PbftSyncProcessRuntimeNextCheck::ValidateCertVotes,
        PbftSyncRuntimeFinalChainHashStatus::Valid,
        PbftSyncFactStatus::Valid,
    );
    assert_eq!(failed.status, PbftSyncAdmissionSessionStatus::ContractError);
    assert!(!failed.can_continue);
    assert_eq!(failed.error_code, "PBFT_SYNC_ADMISSION_REPORT_MISMATCH");
}

#[test]
fn admission_session_terminalizes_peer_failure_and_abort() {
    let mut session = create_pbft_sync_admission_session(admission_initial(false));
    let first = next_pbft_sync_admission_session(&session);
    let rejected = report_pbft_sync_admission_status(
        &mut session,
        first.cursor,
        first.next_check,
        PbftSyncRuntimeFinalChainHashStatus::Invalid,
        PbftSyncFactStatus::Invalid,
    );
    assert_eq!(rejected.status, PbftSyncAdmissionSessionStatus::FailedPeer);
    assert!(rejected.plan.clear_sync_queue);
    assert!(rejected.plan.report_malicious_peer);

    let mut aborted = create_pbft_sync_admission_session(admission_initial(false));
    let step = abort_pbft_sync_admission_session(&mut aborted);
    assert_eq!(step.status, PbftSyncAdmissionSessionStatus::ContractError);
    assert_eq!(step.error_code, "PBFT_SYNC_ADMISSION_SESSION_ABORTED");
}

#[test]
fn admission_session_waits_then_rechecks_final_chain_for_same_candidate() {
    let mut session = create_pbft_sync_admission_session(admission_initial(false));
    let first = next_pbft_sync_admission_session(&session);
    let retry = report_pbft_sync_admission_status(
        &mut session,
        first.cursor,
        first.next_check,
        PbftSyncRuntimeFinalChainHashStatus::Missing,
        PbftSyncFactStatus::NotChecked,
    );
    assert_eq!(retry.status, PbftSyncAdmissionSessionStatus::Active);
    assert!(!retry.complete);
    assert!(retry.has_check);
    assert!(retry.plan.wait_for_finalization);
    assert_eq!(
        retry.next_check,
        PbftSyncProcessRuntimeNextCheck::ValidateFinalChainHash
    );

    let reward = report_pbft_sync_admission_status(
        &mut session,
        retry.cursor,
        retry.next_check,
        PbftSyncRuntimeFinalChainHashStatus::Valid,
        PbftSyncFactStatus::Valid,
    );
    assert_eq!(
        reward.next_check,
        PbftSyncProcessRuntimeNextCheck::CheckRewardVotes
    );
}
