//! Checks how the queued period determines the next validation step.

use super::*;

fn runtime_fact() -> PbftSyncProcessPeriodDataRuntimeFact {
    PbftSyncProcessPeriodDataRuntimeFact {
        block_period: 101,
        block_prev_hash: hash(10_000),
        chain_last_hash: hash(10_000),
        chain_last_period: 100,
        block_in_chain: false,
        final_chain_hash_status: PbftSyncRuntimeFinalChainHashStatus::NotChecked,
        reward_votes_status: PbftSyncFactStatus::NotChecked,
        cert_votes_status: PbftSyncFactStatus::NotChecked,
        transactions_status: PbftSyncFactStatus::NotChecked,
        dag_transaction_hashes: vec![hash(1), hash(2), hash(1)],
        period_data_transaction_hashes: vec![hash(2)],
        missing_transaction_hashes: vec![],
        finalized_transaction_hashes: vec![],
        contains_finalized_transactions: false,
        pillar_data_status: PbftSyncFactStatus::NotChecked,
        extra_data_required: true,
        extra_data_present: true,
        extra_data_pillar_block_hash_present: true,
        pillar_votes_required: true,
        pillar_votes_present: true,
        pillar_votes_status: PbftSyncFactStatus::NotChecked,
        previous_cert_votes_present: true,
        previous_cert_first_vote_has_weight: false,
    }
}

#[test]
fn process_period_runtime_requests_checks_in_legacy_order() {
    let plan = plan_pbft_sync_process_period_data_runtime(runtime_fact());
    assert_eq!(plan.runtime_action, PbftSyncProcessRuntimeAction::RunCheck);
    assert_eq!(
        plan.next_check,
        PbftSyncProcessRuntimeNextCheck::ValidateFinalChainHash
    );
    assert!(plan.replace_previous_block_cert_votes);

    let mut f = runtime_fact();
    f.final_chain_hash_status = PbftSyncRuntimeFinalChainHashStatus::Valid;
    let plan = plan_pbft_sync_process_period_data_runtime(f);
    assert_eq!(
        plan.next_check,
        PbftSyncProcessRuntimeNextCheck::CheckRewardVotes
    );

    let mut f = runtime_fact();
    f.final_chain_hash_status = PbftSyncRuntimeFinalChainHashStatus::Valid;
    f.reward_votes_status = PbftSyncFactStatus::Valid;
    let plan = plan_pbft_sync_process_period_data_runtime(f);
    assert_eq!(
        plan.next_check,
        PbftSyncProcessRuntimeNextCheck::ValidateCertVotes
    );

    let mut f = runtime_fact();
    f.final_chain_hash_status = PbftSyncRuntimeFinalChainHashStatus::Valid;
    f.reward_votes_status = PbftSyncFactStatus::Valid;
    f.cert_votes_status = PbftSyncFactStatus::Valid;
    let plan = plan_pbft_sync_process_period_data_runtime(f);
    assert_eq!(
        plan.next_check,
        PbftSyncProcessRuntimeNextCheck::CheckTransactions
    );
    assert_eq!(
        plan.transaction_query.finalized_lookup_hashes,
        vec![hash(1)]
    );
}

#[test]
fn process_period_runtime_waits_rejects_and_accepts_with_warnings() {
    let mut f = runtime_fact();
    f.final_chain_hash_status = PbftSyncRuntimeFinalChainHashStatus::Missing;
    let plan = plan_pbft_sync_process_period_data_runtime(f);
    assert_eq!(
        plan.runtime_action,
        PbftSyncProcessRuntimeAction::WaitForFinalization
    );
    assert!(plan.retry_same_candidate);

    let mut f = runtime_fact();
    f.block_prev_hash = hash(9);
    let plan = plan_pbft_sync_process_period_data_runtime(f);
    assert_eq!(
        plan.runtime_action,
        PbftSyncProcessRuntimeAction::ClearAndReportPeer
    );
    assert_eq!(
        plan.status,
        PbftSyncPeriodAdmissionStatus::PreviousHashMismatch
    );

    let mut f = runtime_fact();
    f.final_chain_hash_status = PbftSyncRuntimeFinalChainHashStatus::Valid;
    f.reward_votes_status = PbftSyncFactStatus::Valid;
    f.cert_votes_status = PbftSyncFactStatus::Valid;
    f.transactions_status = PbftSyncFactStatus::Valid;
    f.missing_transaction_hashes = vec![hash(1)];
    f.contains_finalized_transactions = true;
    f.pillar_data_status = PbftSyncFactStatus::Valid;
    f.pillar_votes_status = PbftSyncFactStatus::Valid;
    let plan = plan_pbft_sync_process_period_data_runtime(f);
    assert_eq!(plan.runtime_action, PbftSyncProcessRuntimeAction::Accept);
    assert!(plan.accept_period_data);
    assert_eq!(plan.warnings.len(), 1);
    assert!(plan.contains_finalized_transaction_warning);
}

#[test]
fn process_period_runtime_derives_pillar_data_from_queue_metadata() {
    let mut f = runtime_fact();
    f.final_chain_hash_status = PbftSyncRuntimeFinalChainHashStatus::Valid;
    f.reward_votes_status = PbftSyncFactStatus::Valid;
    f.cert_votes_status = PbftSyncFactStatus::Valid;
    f.transactions_status = PbftSyncFactStatus::Valid;
    f.pillar_votes_status = PbftSyncFactStatus::NotRequired;
    f.extra_data_pillar_block_hash_present = false;
    let plan = plan_pbft_sync_process_period_data_runtime(f);
    assert_eq!(
        plan.status,
        PbftSyncPeriodAdmissionStatus::PillarDataInvalid
    );
    assert_eq!(
        plan.runtime_action,
        PbftSyncProcessRuntimeAction::ClearAndReportPeer
    );

    let mut f = runtime_fact();
    f.final_chain_hash_status = PbftSyncRuntimeFinalChainHashStatus::Valid;
    f.reward_votes_status = PbftSyncFactStatus::Valid;
    f.cert_votes_status = PbftSyncFactStatus::Valid;
    f.transactions_status = PbftSyncFactStatus::Valid;
    f.extra_data_required = false;
    f.extra_data_present = true;
    f.pillar_votes_required = false;
    f.pillar_votes_present = false;
    f.pillar_votes_status = PbftSyncFactStatus::NotRequired;
    let plan = plan_pbft_sync_process_period_data_runtime(f);
    assert_eq!(
        plan.status,
        PbftSyncPeriodAdmissionStatus::PillarDataInvalid
    );
}
