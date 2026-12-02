//! Checks preparing and publishing finalization sortition updates.

use super::*;

#[test]
fn finalization_sortition_preparation_publishes_canonical_commit_request() {
    let (path, manager, dag) = finalization_sortition_services("pbft_manager_sortition_prepare");
    let write_set = finalization_sortition_write_set(
        1,
        false,
        finalization_period_data(H256::repeat_byte(4), 3, &[2, 4]),
    );
    let mut stages = vec![PbftFinalizationStorageWriteStage::default()];
    let mut runtime = manager.lock();

    prepare_pbft_finalization_sortition(&mut runtime, &dag, &write_set, &mut stages)
        .expect("canonical preparation succeeds");

    let request = runtime
        .finalization_sortition_commit_request
        .expect("commit request is published");
    assert_eq!(
        request,
        DagTransactionSortitionFinalizationCommitRequest {
            finalized_period:
                crate::dag_transaction_service::DagTransactionSortitionFinalizationRequest {
                    period: 1,
                    efficiency_counts: crate::sortition::PeriodEfficiencyCounts {
                        has_pivot: true,
                        unique_transactions: 3,
                        total_dag_transaction_refs: 6,
                    },
                    non_empty_pbft_chain_size: 1,
                },
            expected_change: None,
        }
    );
    assert_eq!(stages, vec![PbftFinalizationStorageWriteStage::default()]);
    drop(runtime);
    drop(manager);
    drop(dag);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalization_sortition_preparation_rejects_invalid_facts_without_publication() {
    for (case, mutate, expected) in [
        ("malformed", 0_u8, "PBFT_FINALIZE_SORTITION_PERIOD_DATA"),
        (
            "head_mismatch",
            1,
            "PBFT_FINALIZE_SORTITION_CHAIN_HEAD_PERIOD_MISMATCH",
        ),
        (
            "pivot_mismatch",
            2,
            "PBFT_FINALIZE_SORTITION_PIVOT_MISMATCH",
        ),
        (
            "head_overflow",
            3,
            "PBFT_FINALIZE_SORTITION_CHAIN_SIZE_OVERFLOW",
        ),
    ] {
        let (path, manager, dag) =
            finalization_sortition_services(&format!("pbft_manager_sortition_{case}"));
        let mut write_set = finalization_sortition_write_set(
            1,
            false,
            finalization_period_data(H256::repeat_byte(4), 0, &[]),
        );
        let mut runtime = manager.lock();
        match mutate {
            0 => write_set.period_data_rlp = vec![0xc0],
            1 => write_set.block_period = 2,
            2 => write_set.null_anchor = true,
            3 => {
                runtime
                    .chain
                    .write()
                    .expect("PBFT chain lock remains healthy")
                    .state =
                    crate::pbft::chain::PbftChain::new(crate::pbft::chain::PbftChainHead {
                        head_hash: H256::repeat_byte(8),
                        size: u64::MAX,
                        non_empty_size: u64::MAX,
                        last_pbft_block_hash: H256::repeat_byte(3),
                        last_non_null_pbft_dag_anchor_hash: H256::repeat_byte(2),
                    })
                    .expect("maximum head is structurally valid");
            }
            _ => unreachable!(),
        }
        let mut stages = vec![PbftFinalizationStorageWriteStage::default()];

        let error =
            prepare_pbft_finalization_sortition(&mut runtime, &dag, &write_set, &mut stages)
                .expect_err("invalid preparation facts reject");
        assert!(error.to_string().contains(expected), "{case}: {error}");
        assert!(runtime.finalization_sortition_commit_request.is_none());
        assert_eq!(stages, vec![PbftFinalizationStorageWriteStage::default()]);
        drop(runtime);
        drop(manager);
        drop(dag);
        let _ = std::fs::remove_dir_all(path);
    }
}

#[test]
fn finalization_sortition_commit_advances_native_runtime_and_clears_request() {
    let (path, manager, dag) = finalization_sortition_services("pbft_manager_sortition_commit");
    let write_set = finalization_sortition_write_set(
        1,
        false,
        finalization_period_data(H256::repeat_byte(4), 3, &[2, 4]),
    );
    let mut runtime = manager.lock();
    prepare_pbft_finalization_sortition(
        &mut runtime,
        &dag,
        &write_set,
        &mut vec![PbftFinalizationStorageWriteStage::default()],
    )
    .expect("preparation succeeds");
    install_sortition_commit_runtime(&mut runtime, write_set);

    let step = runtime
        .advance_finalization_sortition_commit(&dag, 0)
        .expect("native commit advances");

    assert_eq!(step.runtime_status, PbftFinalizationRuntimeStatus::Active);
    assert_eq!(
        step.action,
        Some(PbftFinalizationRuntimeAction::CommitRewardVotesResetRuntime)
    );
    assert!(runtime.finalization_sortition_commit_request.is_none());
    drop(runtime);
    drop(manager);
    drop(dag);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalization_sortition_commit_rejects_stale_cursor_before_publication() {
    let (path, manager, dag) =
        finalization_sortition_services("pbft_manager_sortition_commit_stale");
    let write_set = finalization_sortition_write_set(
        1,
        false,
        finalization_period_data(H256::repeat_byte(4), 0, &[]),
    );
    let mut runtime = manager.lock();
    prepare_pbft_finalization_sortition(
        &mut runtime,
        &dag,
        &write_set,
        &mut vec![PbftFinalizationStorageWriteStage::default()],
    )
    .expect("preparation succeeds");
    install_sortition_commit_runtime(&mut runtime, write_set);

    let step = runtime
        .advance_finalization_sortition_commit(&dag, 1)
        .expect("stale cursor returns a runtime step");

    assert_eq!(
        step.runtime_status,
        PbftFinalizationRuntimeStatus::ActionMismatch
    );
    assert_eq!(step.error_code, "PBFT_FINALIZE_RUNTIME_CURSOR_MISMATCH");
    assert!(runtime.finalization_sortition_commit_request.is_some());
    drop(runtime);
    drop(manager);
    drop(dag);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn finalization_sortition_commit_preserves_fatal_prefix_on_preview_drift() {
    let (path, manager, dag) =
        finalization_sortition_services_with_interval("pbft_manager_sortition_commit_drift", 1);
    let write_set = finalization_sortition_write_set(
        1,
        false,
        finalization_period_data(H256::repeat_byte(4), 0, &[]),
    );
    let mut runtime = manager.lock();
    prepare_pbft_finalization_sortition(
        &mut runtime,
        &dag,
        &write_set,
        &mut vec![PbftFinalizationStorageWriteStage::default()],
    )
    .expect("preparation succeeds");
    let mut retained = runtime
        .finalization_sortition_commit_request
        .expect("commit request retained");
    assert!(retained.expected_change.is_some());
    retained.expected_change = None;
    runtime.finalization_sortition_commit_request = Some(retained);
    install_sortition_commit_runtime(&mut runtime, write_set);

    let error = runtime
        .advance_finalization_sortition_commit(&dag, 0)
        .expect_err("drift is a fatal invariant");

    assert!(
        error
            .to_string()
            .starts_with("PBFT_FINALIZE_POST_STORAGE_SORTITION_INVARIANT")
    );
    assert!(runtime.finalization_sortition_commit_request.is_some());
    drop(runtime);
    drop(manager);
    drop(dag);
    let _ = std::fs::remove_dir_all(path);
}
