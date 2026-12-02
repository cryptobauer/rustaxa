//! Checks reward cursor rejection and stale reward admission.

use super::*;

#[test]
fn sync_reward_cursor_failure_is_benign_only_at_or_behind_cursor() {
    assert_eq!(
        classify_sync_reward_failure(9, 9),
        PbftSyncIngressAction::StopSyncing
    );
    assert_eq!(
        classify_sync_reward_failure(8, 9),
        PbftSyncIngressAction::StopSyncing
    );
    assert_eq!(
        classify_sync_reward_failure(10, 9),
        PbftSyncIngressAction::Malicious
    );
}

#[test]
fn sync_reward_admission_derives_hashes_and_reports_native_rejection() {
    let (path, storage) = temp_storage("rustaxa_consensus_sync_reward_rejected");
    let service = PbftService::restore(storage, config(0)).unwrap();
    service.complete_bootstrap();
    let requested = vec![H256::repeat_byte(0x61), H256::repeat_byte(0x62)];
    let reward_step = advance_sync_admission_to_reward_votes(&service, requested.clone());
    let identity = service
        .manager
        .pbft_sync_admission_reward_request()
        .expect("reward request identity");
    assert_eq!(identity.cursor, reward_step.cursor);
    assert_eq!(identity.block_period, 2);
    assert_eq!(identity.reward_vote_hashes, requested);

    let (step, records) = service
        .validate_pbft_sync_admission_reward_votes()
        .expect("exact reward request remains pending");
    assert!(records.is_empty());
    assert!(step.complete);
    assert!(!step.plan.accept_period_data);
    drop(service);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn atomic_predecessor_report_reward_capture_rejects_stale_completion() {
    let (path, storage) = temp_storage("rustaxa_consensus_sync_reward_stale");
    let service = PbftService::restore(storage, config(0)).unwrap();
    service.complete_bootstrap();
    let mut first = sync_transaction_admission_fact(Vec::new(), Vec::new());
    first.block_period = 2;
    first.chain_last_period = 1;
    first.reward_vote_hashes = vec![H256::repeat_byte(0x71)];
    assert!(service.begin_pbft_sync_admission(first));
    let first_final_chain = service.pbft_sync_admission_next().unwrap();

    let mut replacement = sync_transaction_admission_fact(Vec::new(), Vec::new());
    replacement.block_period = 2;
    replacement.chain_last_period = 1;
    replacement.reward_vote_hashes = vec![H256::repeat_byte(0x72)];

    assert!(
        service
            .report_pbft_sync_admission_status_with_reward_votes_with(
                first_final_chain.cursor,
                first_final_chain.next_check,
                crate::pbft::sync::PbftSyncRuntimeFinalChainHashStatus::Valid,
                crate::pbft::sync::PbftSyncFactStatus::Valid,
                || {
                    assert!(service.begin_pbft_sync_admission(replacement));
                    let replacement_final_chain = service.pbft_sync_admission_next().unwrap();
                    let replacement_reward = service
                        .report_pbft_sync_admission_status(
                            replacement_final_chain.cursor,
                            replacement_final_chain.next_check,
                            crate::pbft::sync::PbftSyncRuntimeFinalChainHashStatus::Valid,
                            crate::pbft::sync::PbftSyncFactStatus::Valid,
                        )
                        .unwrap();
                    assert_eq!(
                        replacement_reward.next_check,
                        crate::pbft::sync::PbftSyncProcessRuntimeNextCheck::CheckRewardVotes
                    );
                },
            )
            .is_none()
    );
    let replacement_step = service.pbft_sync_admission_next().unwrap();
    assert_eq!(
        replacement_step.next_check,
        crate::pbft::sync::PbftSyncProcessRuntimeNextCheck::CheckRewardVotes
    );
    let replacement_identity = service
        .manager
        .pbft_sync_admission_reward_request()
        .unwrap();
    assert_eq!(
        replacement_identity.reward_vote_hashes,
        vec![H256::repeat_byte(0x72)]
    );
    drop(service);
    let _ = std::fs::remove_dir_all(path);
}
