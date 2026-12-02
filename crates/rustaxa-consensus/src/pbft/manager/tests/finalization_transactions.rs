//! Checks publication of finalized transaction status.

use super::*;

#[test]
fn finalization_transaction_status_advances_from_retained_period_data() {
    let (path, manager, dag) =
        finalization_sortition_services("pbft_manager_transaction_status_advance");
    let mut write_set = finalization_sortition_write_set(
        7,
        false,
        finalization_period_data(H256::repeat_byte(4), 1, &[]),
    );
    write_set.transaction_location_writes = vec![PbftFinalizationPositionedHash {
        hash: H256::repeat_byte(9),
        position: 0,
    }];
    let retained_period_data = write_set.period_data_rlp.clone();
    let mut runtime = manager.lock();
    install_transaction_status_runtime(&mut runtime, write_set);
    let account_facts = vec![
        crate::transaction_service::TransactionServiceAccountNonceFact {
            sender: ethereum_types::H160::repeat_byte(3).0,
            account_found: true,
            account_nonce: [4; 32],
        },
    ];
    let transactions = FinalizedTransactionStatusStub {
        accepted_count: 1,
        error: None,
        request: Mutex::new(None),
    };

    let step = runtime
        .advance_finalization_transaction_status(&transactions, 0, 42, account_facts.clone())
        .expect("native transaction status advances");

    assert_eq!(step.runtime_status, PbftFinalizationRuntimeStatus::Active);
    assert_eq!(
        step.action,
        Some(PbftFinalizationRuntimeAction::UpdatePbftChain)
    );
    assert_eq!(
        *transactions.request.lock().expect("request lock"),
        Some((7, 42, account_facts, retained_period_data))
    );
    drop(runtime);
    drop(manager);
    drop(dag);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalization_transaction_status_rejects_count_mismatch() {
    let (path, manager, dag) =
        finalization_sortition_services("pbft_manager_transaction_status_count");
    let mut write_set = finalization_sortition_write_set(
        7,
        false,
        finalization_period_data(H256::repeat_byte(4), 1, &[]),
    );
    write_set.transaction_location_writes = vec![PbftFinalizationPositionedHash {
        hash: H256::repeat_byte(9),
        position: 0,
    }];
    let mut runtime = manager.lock();
    install_transaction_status_runtime(&mut runtime, write_set);
    let transactions = FinalizedTransactionStatusStub {
        accepted_count: 0,
        error: None,
        request: Mutex::new(None),
    };

    let step = runtime
        .advance_finalization_transaction_status(&transactions, 0, 42, Vec::new())
        .expect("count mismatch returns a failed runtime step");

    assert_eq!(
        step.runtime_status,
        PbftFinalizationRuntimeStatus::ActionFailed
    );
    assert_eq!(
        step.error_code,
        "PBFT_FINALIZE_LIVE_MUTATION_TRANSACTION_COUNT_MISMATCH"
    );
    drop(runtime);
    drop(manager);
    drop(dag);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalization_transaction_status_preserves_fatal_native_error_prefix() {
    let (path, manager, dag) =
        finalization_sortition_services("pbft_manager_transaction_status_error");
    let write_set = finalization_sortition_write_set(
        7,
        false,
        finalization_period_data(H256::repeat_byte(4), 0, &[]),
    );
    let mut runtime = manager.lock();
    install_transaction_status_runtime(&mut runtime, write_set);
    let transactions = FinalizedTransactionStatusStub {
        accepted_count: 0,
        error: Some("decode failed"),
        request: Mutex::new(None),
    };

    let error = runtime
        .advance_finalization_transaction_status(&transactions, 0, 42, Vec::new())
        .expect_err("native status failure is a fatal post-storage invariant");

    assert_eq!(
        error.to_string(),
        "PBFT_FINALIZE_POST_STORAGE_TRANSACTION_STATUS_INVARIANT:decode failed"
    );
    let step = crate::pbft::finalization::next_pbft_finalization_runtime_action(
        runtime
            .finalization_runtime_session
            .as_ref()
            .expect("session remains retained"),
    );
    assert_eq!(step.action_index, 0);
    assert_eq!(
        step.action,
        Some(PbftFinalizationRuntimeAction::UpdateFinalizedTransactions)
    );
    drop(runtime);
    drop(manager);
    drop(dag);
    let _ = std::fs::remove_dir_all(path);
}
