//! Checks native transaction admission and generation checks.

use super::*;

#[test]
fn sync_transaction_admission_accepts_valid_native_inputs() {
    let (path, storage) = temp_storage("rustaxa_consensus_sync_transaction_valid");
    let service = PbftService::restore(storage.clone(), config(0)).unwrap();
    service.complete_bootstrap();
    let dag_transaction_service = dag_service(storage.clone());
    let final_chain = final_chain_with_pillar_voters(storage, &[]);
    let hash = H256::repeat_byte(0x11);
    advance_sync_admission_to_transactions(
        &service,
        sync_transaction_admission_fact(vec![hash], vec![hash]),
    );

    let step = service
        .validate_pbft_sync_admission_transactions(
            &dag_transaction_service,
            &final_chain,
            vec![PeriodDataQueueTransactionIdentity {
                input_index: 7,
                hash,
                transaction_nonce: U256::one().to_big_endian(),
                sender: [0x51; 20],
            }],
        )
        .expect("exact request remains pending");

    assert!(step.complete);
    assert!(step.plan.accept_period_data);
    assert!(step.plan.warnings.is_empty());
    assert!(!step.plan.contains_finalized_transaction_warning);
    drop(service);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn sync_transaction_admission_preserves_missing_warning() {
    let (path, storage) = temp_storage("rustaxa_consensus_sync_transaction_missing");
    let service = PbftService::restore(storage.clone(), config(0)).unwrap();
    service.complete_bootstrap();
    let dag_transaction_service = dag_service(storage.clone());
    let final_chain = final_chain_with_pillar_voters(storage, &[]);
    let missing = H256::repeat_byte(0x22);
    advance_sync_admission_to_transactions(
        &service,
        sync_transaction_admission_fact(vec![missing], Vec::new()),
    );

    let step = service
        .validate_pbft_sync_admission_transactions(
            &dag_transaction_service,
            &final_chain,
            Vec::new(),
        )
        .unwrap();
    assert_eq!(
        step.plan.warnings,
        vec![crate::pbft::sync::PbftSyncTransactionWarning {
            hash: missing,
            kind: crate::pbft::sync::PbftSyncTransactionWarningKind::MissingTransaction,
        }]
    );
    assert!(!step.plan.contains_finalized_transaction_warning);
    drop(service);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn sync_transaction_admission_preserves_first_finalized_warning() {
    let (path, storage) = temp_storage("rustaxa_consensus_sync_transaction_finalized");
    let service = PbftService::restore(storage.clone(), config(0)).unwrap();
    service.complete_bootstrap();
    let dag_transaction_service = dag_service(storage.clone());
    let final_chain = final_chain_with_pillar_voters(storage.clone(), &[]);
    let finalized = H256::repeat_byte(0x33);
    storage
        .transaction()
        .write_location(finalized, 1, 0, false)
        .unwrap();
    advance_sync_admission_to_transactions(
        &service,
        sync_transaction_admission_fact(vec![finalized], vec![finalized]),
    );

    let step = service
        .validate_pbft_sync_admission_transactions(
            &dag_transaction_service,
            &final_chain,
            vec![PeriodDataQueueTransactionIdentity {
                input_index: 4,
                hash: finalized,
                transaction_nonce: [0; 32],
                sender: [0x52; 20],
            }],
        )
        .unwrap();
    assert_eq!(
        step.plan.warnings,
        vec![crate::pbft::sync::PbftSyncTransactionWarning {
            hash: finalized,
            kind: crate::pbft::sync::PbftSyncTransactionWarningKind::FinalizedTransaction,
        }]
    );
    assert!(step.plan.contains_finalized_transaction_warning);
    drop(service);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn sync_transaction_admission_exact_aborts_native_lookup_error() {
    let (path, storage) = temp_storage("rustaxa_consensus_sync_transaction_error");
    let service = PbftService::restore(storage.clone(), config(0)).unwrap();
    service.complete_bootstrap();
    let dag_transaction_service = dag_service(storage.clone());
    let final_chain = final_chain_with_pillar_voters(storage, &[]);
    advance_sync_admission_to_transactions(
        &service,
        sync_transaction_admission_fact(vec![H256::zero()], Vec::new()),
    );

    let step = service
        .validate_pbft_sync_admission_transactions(
            &dag_transaction_service,
            &final_chain,
            Vec::new(),
        )
        .expect("zero lookup hash must return an exact terminal step");
    assert!(!step.can_continue);
    assert_eq!(step.error_code, "PBFT_SYNC_ADMISSION_SESSION_ABORTED");
    assert!(service.pbft_sync_admission_next().is_none());
    drop(service);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn stale_sync_transaction_error_does_not_abort_replacement_generation() {
    let (path, storage) = temp_storage("rustaxa_consensus_sync_transaction_stale_error");
    let service = PbftService::restore(storage.clone(), config(0)).unwrap();
    service.complete_bootstrap();
    let dag_transaction_service = dag_service(storage.clone());
    let final_chain = final_chain_with_pillar_voters(storage, &[]);
    advance_sync_admission_to_transactions(
        &service,
        sync_transaction_admission_fact(vec![H256::zero()], Vec::new()),
    );
    let replacement = sync_transaction_admission_fact(vec![H256::repeat_byte(0x42)], Vec::new());

    let stale = service.validate_pbft_sync_admission_transactions_with(
        &dag_transaction_service,
        &final_chain,
        Vec::new(),
        || assert!(service.begin_pbft_sync_admission(replacement)),
    );
    assert!(stale.is_none());
    let replacement_step = service.pbft_sync_admission_next().unwrap();
    assert_eq!(replacement_step.cursor, 0);
    assert_eq!(
        replacement_step.next_check,
        crate::pbft::sync::PbftSyncProcessRuntimeNextCheck::ValidateFinalChainHash
    );
    drop(service);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn stale_sync_transaction_completion_does_not_mutate_replacement_generation() {
    let (path, storage) = temp_storage("rustaxa_consensus_sync_transaction_stale");
    let service = PbftService::restore(storage, config(0)).unwrap();
    service.complete_bootstrap();
    let first = sync_transaction_admission_fact(vec![H256::repeat_byte(0x41)], Vec::new());
    advance_sync_admission_to_transactions(&service, first);
    let stale = service
        .manager
        .pbft_sync_admission_transaction_request()
        .expect("transaction request identity");
    let replacement = sync_transaction_admission_fact(vec![H256::repeat_byte(0x42)], Vec::new());
    assert!(service.begin_pbft_sync_admission(replacement));

    assert!(
        service
            .manager
            .report_pbft_sync_admission_transactions_exact(
                stale,
                crate::pbft::sync::PbftSyncAdmissionTransactionReport {
                    missing_transaction_hashes: vec![H256::repeat_byte(0x41)],
                    finalized_transaction_hashes: Vec::new(),
                    contains_finalized_transactions: false,
                },
            )
            .is_none()
    );
    let replacement_step = service.pbft_sync_admission_next().unwrap();
    assert_eq!(replacement_step.cursor, 0);
    assert_eq!(
        replacement_step.next_check,
        crate::pbft::sync::PbftSyncProcessRuntimeNextCheck::ValidateFinalChainHash
    );
    drop(service);
    let _ = std::fs::remove_dir_all(path);
}
