//! Checks exact sync session ownership and FinalChain validation.

use super::*;

#[test]
fn sync_admission_is_owned_by_native_pbft_service() {
    use crate::pbft::sync::{
        PbftSyncAdmissionInitialFact, PbftSyncAdmissionTransactionReport, PbftSyncFactStatus,
        PbftSyncRuntimeFinalChainHashStatus,
    };

    let (path, storage) = temp_storage("rustaxa_consensus_pbft_service_sync_owner");
    storage
        .period()
        .write(9, &[0xc8, 0xc0, 0xc1])
        .expect("period data persists");
    let service = PbftService::restore(storage, config(1)).unwrap();
    let initial = PbftSyncAdmissionInitialFact {
        block_period: 10,
        block_prev_hash: H256::repeat_byte(9),
        chain_last_hash: H256::repeat_byte(9),
        chain_last_period: 9,
        block_in_chain: false,
        candidate_final_chain_hash: H256::zero(),
        reward_vote_hashes: Vec::new(),
        dag_transaction_hashes: vec![H256::repeat_byte(1)],
        period_data_transaction_hashes: Vec::new(),
        extra_data_required: false,
        extra_data_present: false,
        extra_data_pillar_block_hash_present: false,
        pillar_votes_required: false,
        pillar_votes_present: false,
        previous_cert_votes_present: true,
        previous_cert_first_vote_has_weight: false,
    };

    assert!(!service.begin_pbft_sync_admission(initial.clone()));
    assert!(service.pbft_sync_admission_next().is_none());
    service.complete_bootstrap();
    assert!(service.begin_pbft_sync_admission(initial.clone()));

    let final_chain = service.pbft_sync_admission_next().expect("session starts");
    let reward = service
        .report_pbft_sync_admission_status(
            final_chain.cursor,
            final_chain.next_check,
            PbftSyncRuntimeFinalChainHashStatus::Valid,
            PbftSyncFactStatus::Valid,
        )
        .expect("FinalChain report advances");
    let cert = service
        .report_pbft_sync_admission_status(
            reward.cursor,
            reward.next_check,
            PbftSyncRuntimeFinalChainHashStatus::Valid,
            PbftSyncFactStatus::Valid,
        )
        .expect("reward report advances");
    let transactions = service
        .report_pbft_sync_admission_status(
            cert.cursor,
            cert.next_check,
            PbftSyncRuntimeFinalChainHashStatus::Valid,
            PbftSyncFactStatus::Valid,
        )
        .expect("cert report advances");
    assert_eq!(
        transactions.next_check,
        crate::pbft::sync::PbftSyncProcessRuntimeNextCheck::CheckTransactions
    );
    let accepted = report_sync_admission_transactions_for_test(
        &service,
        PbftSyncAdmissionTransactionReport {
            missing_transaction_hashes: vec![H256::repeat_byte(1)],
            finalized_transaction_hashes: vec![H256::repeat_byte(2)],
            contains_finalized_transactions: true,
        },
    );
    assert!(accepted.complete);
    assert!(accepted.plan.accept_period_data);
    assert_eq!(accepted.plan.warnings.len(), 2);
    assert!(service.pbft_sync_admission_next().is_none());

    assert!(service.begin_pbft_sync_admission(initial));
    let step = service
        .pbft_sync_admission_next()
        .expect("replacement starts");
    let mismatch = service
        .report_pbft_sync_admission_status(
            step.cursor + 1,
            step.next_check,
            PbftSyncRuntimeFinalChainHashStatus::Valid,
            PbftSyncFactStatus::Valid,
        )
        .expect("mismatch returns terminal step");
    assert!(mismatch.complete);
    assert!(!mismatch.can_continue);
    assert!(service.pbft_sync_admission_next().is_none());

    drop(service);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn sync_final_chain_hash_admission_reports_valid_expected_hash() {
    let (path, storage) = temp_storage("rustaxa_consensus_sync_final_chain_valid");
    let service = PbftService::restore(storage.clone(), config(0)).unwrap();
    service.complete_bootstrap();
    let final_chain = final_chain_with_pillar_voters_and_delay(storage, &[], 2);
    assert!(
        service.begin_pbft_sync_admission(sync_final_chain_admission_fact(
            H256::zero(),
            vec![H256::repeat_byte(0x81)],
        ))
    );

    let (_, records, validation) = service
        .validate_pbft_sync_admission_final_chain_hash(&final_chain)
        .expect("exact FinalChain request");
    assert!(records.is_empty());
    assert_eq!(
        validation.status,
        crate::pbft::manager::PbftManagerFinalChainHashStatus::Valid
    );
    assert_eq!(validation.expected_hash, H256::zero());
    assert!(validation.error_code.is_empty());
    drop(service);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn sync_final_chain_hash_admission_reports_invalid_expected_hash() {
    let (path, storage) = temp_storage("rustaxa_consensus_sync_final_chain_invalid");
    let service = PbftService::restore(storage.clone(), config(0)).unwrap();
    service.complete_bootstrap();
    let final_chain = final_chain_with_pillar_voters_and_delay(storage, &[], 2);
    assert!(
        service.begin_pbft_sync_admission(sync_final_chain_admission_fact(
            H256::repeat_byte(0x91),
            Vec::new(),
        ))
    );

    let (_, records, validation) = service
        .validate_pbft_sync_admission_final_chain_hash(&final_chain)
        .expect("exact FinalChain request");
    assert!(records.is_empty());
    assert_eq!(
        validation.status,
        crate::pbft::manager::PbftManagerFinalChainHashStatus::Invalid
    );
    assert_eq!(validation.expected_hash, H256::zero());
    assert_eq!(
        validation.error_code,
        "PBFT_MANAGER_FINAL_CHAIN_HASH_MISMATCH"
    );
    drop(service);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn sync_final_chain_hash_admission_reports_missing_hash() {
    let (path, storage) = temp_storage("rustaxa_consensus_sync_final_chain_missing");
    let service = PbftService::restore(storage.clone(), config(0)).unwrap();
    service.complete_bootstrap();
    let final_chain = final_chain_with_pillar_voters(storage, &[]);
    assert!(
        service
            .begin_pbft_sync_admission(sync_final_chain_admission_fact(H256::zero(), Vec::new(),))
    );

    let (step, records, validation) = service
        .validate_pbft_sync_admission_final_chain_hash(&final_chain)
        .expect("exact FinalChain request");
    assert!(records.is_empty());
    assert_eq!(
        validation.status,
        crate::pbft::manager::PbftManagerFinalChainHashStatus::Missing
    );
    assert_eq!(
        validation.error_code,
        "PBFT_MANAGER_FINAL_CHAIN_HASH_MISSING"
    );
    assert!(step.plan.wait_for_finalization);
    drop(service);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn sync_legacy_first_commitment_still_requires_a_valid_certificate() {
    use crate::pbft::sync::{
        PbftSyncFactStatus, PbftSyncProcessRuntimeNextCheck, PbftSyncRuntimeFinalChainHashStatus,
    };
    use rustaxa_types::{
        DposTokenAmount, FinalChainLogBloom, GenesisDposConfig, StoredFinalChainBlockHeader,
        codec::rlp::final_chain::StoredBlockHeaderRlpOwned,
    };

    let (path, storage) = temp_storage("rustaxa_consensus_sync_legacy_commitment");
    let service = PbftService::restore(storage.clone(), config(0)).unwrap();
    service.complete_bootstrap();
    let final_chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        0.into(),
        0,
        vec![],
        vec![],
        GenesisDposConfig {
            delegation_delay: 1,
            ..Default::default()
        },
        crate::FinalChainRewardsConfig {
            cornus_period: 10.into(),
            ..Default::default()
        },
    )
    .unwrap();
    let hash = H256::repeat_byte(0x51);
    let header = StoredBlockHeaderRlpOwned::from(&StoredFinalChainBlockHeader {
        parent_hash: H256::zero(),
        state_root: H256::repeat_byte(0x52),
        transactions_root: H256::zero(),
        receipts_root: H256::zero(),
        log_bloom: FinalChainLogBloom::ZERO,
        gas_used: 0.into(),
        total_reward: DposTokenAmount::zero(),
    });
    storage
        .final_chain()
        .write_block_header_with_snapshots(1, hash, header.as_bytes(), &[0xc0], None, None)
        .unwrap();
    assert_eq!(
        final_chain.pbft_final_chain_hash(2).unwrap(),
        Some([0x52; 32])
    );
    let reward_block = H256::repeat_byte(0x53);
    let reward_votes = seed_reward_cert_votes(&service, reward_block, 1);
    let reset = service
        .apply_reward_votes_reset(crate::pbft_vote_runtime::RewardVoteResetApplyRequest {
            period: 1,
            round: 2,
            step: 3,
            block_hash: reward_block,
            sync: false,
        })
        .unwrap();
    assert!(reset.status.is_success());
    assert!(service.begin_pbft_sync_admission(sync_final_chain_admission_fact(hash, reward_votes)));
    let (check, _, _) = service
        .validate_pbft_sync_admission_final_chain_hash(&final_chain)
        .unwrap();
    assert_eq!(
        check.next_check,
        PbftSyncProcessRuntimeNextCheck::ValidateCertVotes
    );
    assert!(!check.plan.accept_period_data);
    let rejected = service
        .report_pbft_sync_admission_status(
            check.cursor,
            check.next_check,
            PbftSyncRuntimeFinalChainHashStatus::NotChecked,
            PbftSyncFactStatus::Invalid,
        )
        .unwrap();
    assert!(!rejected.plan.accept_period_data);
    assert!(rejected.plan.report_malicious_peer);
    assert_eq!(
        final_chain.pbft_final_chain_hash(2).unwrap(),
        Some([0x52; 32])
    );
    drop(final_chain);
    drop(service);
    drop(storage);
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn stale_sync_final_chain_completion_preserves_replacement_reward_request() {
    let (path, storage) = temp_storage("rustaxa_consensus_sync_final_chain_stale");
    let service = PbftService::restore(storage.clone(), config(0)).unwrap();
    service.complete_bootstrap();
    let final_chain = final_chain_with_pillar_voters_and_delay(storage, &[], 2);
    assert!(
        service.begin_pbft_sync_admission(sync_final_chain_admission_fact(
            H256::zero(),
            vec![H256::repeat_byte(0xa1)],
        ))
    );
    let replacement =
        sync_final_chain_admission_fact(H256::repeat_byte(0xa2), vec![H256::repeat_byte(0xa3)]);

    assert!(
        service
            .validate_pbft_sync_admission_final_chain_hash_with(&final_chain, || {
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
            })
            .is_none()
    );
    let replacement_step = service.pbft_sync_admission_next().unwrap();
    assert_eq!(
        replacement_step.next_check,
        crate::pbft::sync::PbftSyncProcessRuntimeNextCheck::CheckRewardVotes
    );
    assert_eq!(
        service
            .manager
            .pbft_sync_admission_reward_request()
            .unwrap()
            .reward_vote_hashes,
        vec![H256::repeat_byte(0xa3)]
    );
    drop(service);
    let _ = std::fs::remove_dir_all(path);
}
