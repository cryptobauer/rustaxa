//! Checks transaction lookup order and warnings during sync admission.

use super::*;

fn fact() -> PbftSyncPeriodAdmissionFact {
    PbftSyncPeriodAdmissionFact {
        block_period: 101,
        block_prev_hash: hash(10_000),
        chain_last_hash: hash(10_000),
        chain_last_period: 100,
        block_in_chain: false,
        final_chain_hash_status: PbftSyncFinalChainHashStatus::Valid,
        reward_votes_status: PbftSyncFactStatus::Valid,
        cert_votes_status: PbftSyncFactStatus::Valid,
        missing_transaction_hashes: vec![],
        finalized_transaction_hashes: vec![],
        contains_finalized_transactions: false,
        pillar_data_status: PbftSyncFactStatus::Valid,
        pillar_votes_status: PbftSyncFactStatus::NotRequired,
    }
}

#[test]
fn accepts_and_carries_transaction_fact_warnings() {
    let mut f = fact();
    f.missing_transaction_hashes = vec![hash(1), hash(2)];
    f.finalized_transaction_hashes = vec![hash(3)];
    f.contains_finalized_transactions = true;

    let plan = plan_pbft_sync_period_admission(f);
    assert!(plan.is_accepted());
    assert_eq!(plan.decision, PbftSyncPeriodAdmissionDecision::Accept);
    assert_eq!(plan.status, PbftSyncPeriodAdmissionStatus::Accepted);
    assert_eq!(plan.warnings.len(), 3);
    assert_eq!(
        plan.warnings[0].kind,
        PbftSyncTransactionWarningKind::MissingTransaction
    );
    assert_eq!(plan.warnings[0].hash, hash(1));
    assert_eq!(
        plan.warnings[2].kind,
        PbftSyncTransactionWarningKind::FinalizedTransaction
    );
    assert_eq!(plan.warnings[2].hash, hash(3));
    assert!(plan.contains_finalized_transaction_warning);
}

#[test]
fn runtime_plan_wraps_base_plan_without_behavior_change() {
    let runtime_plan = plan_pbft_sync_period_admission_runtime(fact());
    assert_eq!(runtime_plan.action, PbftSyncAdmissionRuntimeAction::Accept);
    assert!(runtime_plan.is_accepted());
    assert!(!runtime_plan.clear_sync_queue());
    assert!(!runtime_plan.report_malicious_peer());
    assert!(!runtime_plan.wait_for_finalization());
    assert!(runtime_plan.accept_period_data());
}

#[test]
fn runtime_plan_wraps_transaction_query_and_admission() {
    let runtime_plan = plan_pbft_sync_runtime(
        fact(),
        PbftSyncTransactionQueryFact {
            dag_transaction_hashes: vec![
                H256::from_low_u64_be(1),
                H256::from_low_u64_be(2),
                H256::from_low_u64_be(1),
            ],
            period_data_transaction_hashes: vec![H256::from_low_u64_be(2)],
        },
    );

    assert_eq!(
        runtime_plan.period_admission.action,
        PbftSyncAdmissionRuntimeAction::Accept
    );
    assert!(runtime_plan.is_accepted());
    assert_eq!(
        runtime_plan.transaction_query.finalized_lookup_hashes,
        vec![H256::from_low_u64_be(1)]
    );
    assert!(runtime_plan.requires_transaction_lookup());
}

#[test]
fn transaction_query_plans_unique_missing_dag_transactions_in_order() {
    let plan = plan_pbft_sync_transaction_query(PbftSyncTransactionQueryFact {
        dag_transaction_hashes: vec![
            H256::from_low_u64_be(1),
            H256::from_low_u64_be(2),
            H256::from_low_u64_be(1),
            H256::from_low_u64_be(3),
            H256::from_low_u64_be(4),
        ],
        period_data_transaction_hashes: vec![H256::from_low_u64_be(2), H256::from_low_u64_be(4)],
    });

    assert_eq!(
        plan.finalized_lookup_hashes,
        vec![H256::from_low_u64_be(1), H256::from_low_u64_be(3)]
    );
}

#[test]
fn drops_known_and_stale_blocks_without_peer_penalty() {
    let mut f = fact();
    f.block_in_chain = true;
    let plan = plan_pbft_sync_period_admission(f);
    assert_eq!(plan.decision, PbftSyncPeriodAdmissionDecision::Drop);
    assert_eq!(
        plan.status,
        PbftSyncPeriodAdmissionStatus::BlockAlreadyInChain
    );
    assert!(!plan.clear_sync_queue);
    assert!(!plan.report_malicious_peer);

    let mut f = fact();
    f.block_period = 100;
    f.block_prev_hash = hash(1);
    let plan = plan_pbft_sync_period_admission(f);
    assert_eq!(plan.decision, PbftSyncPeriodAdmissionDecision::Drop);
    assert_eq!(plan.status, PbftSyncPeriodAdmissionStatus::StalePeriod);
    assert!(!plan.clear_sync_queue);
    assert!(!plan.report_malicious_peer);
}

#[test]
fn rejects_non_stale_previous_hash_mismatch() {
    let mut f = fact();
    f.block_prev_hash = hash(1);

    let plan = plan_pbft_sync_period_admission(f);
    assert_eq!(
        plan.decision,
        PbftSyncPeriodAdmissionDecision::ClearAndReportPeer
    );
    assert_eq!(
        plan.status,
        PbftSyncPeriodAdmissionStatus::PreviousHashMismatch
    );
    assert!(plan.clear_sync_queue);
    assert!(plan.report_malicious_peer);
}

#[test]
fn waits_for_missing_final_chain_without_peer_penalty() {
    let mut f = fact();
    f.final_chain_hash_status = PbftSyncFinalChainHashStatus::Missing;

    let plan = plan_pbft_sync_period_admission(f);
    assert_eq!(
        plan.decision,
        PbftSyncPeriodAdmissionDecision::WaitForFinalization
    );
    assert_eq!(
        plan.status,
        PbftSyncPeriodAdmissionStatus::FinalChainHashMissing
    );
    assert!(plan.wait_for_finalization);
    assert!(!plan.clear_sync_queue);
    assert!(!plan.report_malicious_peer);
}

#[test]
fn invalid_vote_and_pillar_facts_clear_and_report() {
    let mut f = fact();
    f.reward_votes_status = PbftSyncFactStatus::Invalid;
    let plan = plan_pbft_sync_period_admission(f);
    assert_eq!(
        plan.status,
        PbftSyncPeriodAdmissionStatus::RewardVotesInvalid
    );
    assert!(plan.clear_sync_queue);

    let mut f = fact();
    f.cert_votes_status = PbftSyncFactStatus::Invalid;
    assert_eq!(
        plan_pbft_sync_period_admission(f).status,
        PbftSyncPeriodAdmissionStatus::CertVotesInvalid
    );

    let mut f = fact();
    f.pillar_data_status = PbftSyncFactStatus::Invalid;
    assert_eq!(
        plan_pbft_sync_period_admission(f).status,
        PbftSyncPeriodAdmissionStatus::PillarDataInvalid
    );

    let mut f = fact();
    f.pillar_votes_status = PbftSyncFactStatus::Invalid;
    assert_eq!(
        plan_pbft_sync_period_admission(f).status,
        PbftSyncPeriodAdmissionStatus::PillarVotesInvalid
    );
}

#[test]
fn not_checked_and_not_required_facts_do_not_reject() {
    let mut f = fact();
    f.reward_votes_status = PbftSyncFactStatus::NotChecked;
    f.cert_votes_status = PbftSyncFactStatus::NotChecked;
    f.pillar_data_status = PbftSyncFactStatus::NotChecked;
    f.pillar_votes_status = PbftSyncFactStatus::NotRequired;

    assert!(plan_pbft_sync_period_admission(f).is_accepted());
}
