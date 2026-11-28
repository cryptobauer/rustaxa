//! Checks durable order, sortition updates and rollback.

use super::*;

#[test]
fn finalized_order_clears_transaction_sidecars_only_after_dag_commit() -> Result<()> {
    let path = unique_temp_dir("rustaxa_consensus_dag_transaction_finalization");
    let storage = Arc::new(Storage::new(Config::new(path.clone()))?);
    let mut config = service_config();
    config.dag.dag_expiry_limit = 1;
    let root = DagTransactionService::restore(storage.clone(), config)?;
    let expired_hash = H256::repeat_byte(3);
    let anchor_hash = H256::repeat_byte(8);
    let transaction_hash = H256::repeat_byte(7);
    {
        let mut dag = root.lock_dag()?;
        dag.state.add_block(DagManagerBlock {
            hash: expired_hash,
            pivot: H256::repeat_byte(1),
            tips: Vec::new(),
            level: 3,
            difficulty: 90,
        })?;
    }
    save_dag_block_to_storage(
        storage.as_ref(),
        expired_hash,
        3,
        0,
        &composed_add_block_rlp(
            H256::repeat_byte(1),
            3,
            std::slice::from_ref(&transaction_hash),
        ),
    )?;
    save_dag_block_to_storage(
        storage.as_ref(),
        anchor_hash,
        5,
        0,
        &composed_add_block_rlp(H256::repeat_byte(1), 5, &[]),
    )?;
    storage.transaction().write(transaction_hash, &[0xA7])?;
    root.lock_transaction()?
        .sidecar
        .insert_non_finalized(transaction_hash, vec![0xA7])?;

    let error = root
        .apply_finalized_order(anchor_hash, 2, vec![anchor_hash])
        .expect_err("an invalid period must fail before sidecar publication");
    assert!(
        error
            .to_string()
            .contains("DAG_RUNTIME_SET_FINALIZED_ORDER")
    );
    assert!(
        root.lock_transaction()?
            .sidecar
            .contains_non_finalized(transaction_hash)
    );

    let report = root.apply_finalized_order(anchor_hash, 1, vec![anchor_hash])?;
    assert_eq!(report.finalized_count, 1);
    assert_eq!(report.expired_hashes, vec![expired_hash]);
    assert!(
        !root
            .lock_transaction()?
            .sidecar
            .contains_non_finalized(transaction_hash)
    );
    assert!(
        storage
            .transaction()
            .rlp(transaction_hash)?
            .unwrap_or_default()
            .is_empty()
    );
    drop(root);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn sortition_preview_and_commit_apply_and_return_live_sortition_facts() -> Result<()> {
    let path = unique_temp_dir("rustaxa_consensus_dag_transaction_sortition_commit");
    let storage = Arc::new(Storage::new(Config::new(path.clone()))?);
    let mut config = service_config();
    config.sortition.changing_interval = 2;
    config.sortition.computation_interval = 2;
    let root = DagTransactionService::restore(storage.clone(), config)?;

    let finalized_period = DagTransactionSortitionFinalizationRequest {
        period: 2,
        efficiency_counts: PeriodEfficiencyCounts {
            has_pivot: true,
            unique_transactions: 1,
            total_dag_transaction_refs: 2,
        },
        non_empty_pbft_chain_size: 2,
    };
    let preview = root.preview_finalized_period(finalized_period)?;
    assert!(preview.is_some());
    let commit = root.commit_finalized_period_with_live_snapshot(
        DagTransactionSortitionFinalizationCommitRequest {
            finalized_period,
            expected_change: preview,
        },
    )?;
    assert_eq!(preview, commit.change);
    assert_eq!(
        commit.params_changes_count, 2,
        "genesis and one generated update"
    );
    assert_eq!(
        commit.current_threshold_upper,
        commit
            .change
            .expect("commit must emit change")
            .threshold_upper
    );
    assert_eq!(sortition_snapshot(&root)?.0, commit.current_threshold_upper);

    drop(root);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn sortition_preview_and_commit_without_pivot_preserves_live_state() -> Result<()> {
    let path = unique_temp_dir("rustaxa_consensus_dag_transaction_sortition_no_pivot");
    let storage = Arc::new(Storage::new(Config::new(path.clone()))?);
    let mut config = service_config();
    config.sortition.changing_interval = 2;
    config.sortition.computation_interval = 2;
    let root = DagTransactionService::restore(storage.clone(), config)?;

    let snapshot = sortition_snapshot(&root)?;
    let finalized_period = DagTransactionSortitionFinalizationRequest {
        period: 1,
        efficiency_counts: PeriodEfficiencyCounts {
            has_pivot: false,
            unique_transactions: 10,
            total_dag_transaction_refs: 0,
        },
        non_empty_pbft_chain_size: 1,
    };
    let preview = root.preview_finalized_period(finalized_period)?;
    assert!(preview.is_none());
    let commit = root.commit_finalized_period_with_live_snapshot(
        DagTransactionSortitionFinalizationCommitRequest {
            finalized_period,
            expected_change: preview,
        },
    )?;
    assert_eq!(preview, commit.change);
    assert_eq!(sortition_snapshot(&root)?, snapshot);

    drop(root);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn sortition_commit_rejects_change_mismatch_and_keeps_state() -> Result<()> {
    let path = unique_temp_dir("rustaxa_consensus_dag_transaction_sortition_mismatch");
    let storage = Arc::new(Storage::new(Config::new(path.clone()))?);
    let mut config = service_config();
    config.sortition.changing_interval = 2;
    config.sortition.computation_interval = 2;
    let root = DagTransactionService::restore(storage.clone(), config)?;

    let finalized_period = DagTransactionSortitionFinalizationRequest {
        period: 2,
        efficiency_counts: PeriodEfficiencyCounts {
            has_pivot: true,
            unique_transactions: 1,
            total_dag_transaction_refs: 2,
        },
        non_empty_pbft_chain_size: 2,
    };
    let preview = root.preview_finalized_period(finalized_period)?;
    let mut malformed_expected = preview.expect("preview must change");
    malformed_expected.threshold_upper = malformed_expected.threshold_upper.saturating_add(1);
    let snapshot = sortition_snapshot(&root)?;
    let mismatch_error = root
        .commit_finalized_period_with_live_snapshot(
            DagTransactionSortitionFinalizationCommitRequest {
                finalized_period,
                expected_change: Some(malformed_expected),
            },
        )
        .expect_err("changed sortition should reject malformed expected transition");
    assert!(
        mismatch_error
            .to_string()
            .contains("PBFT_FINALIZE_SORTITION_CHANGE_MISMATCH")
    );
    assert_eq!(sortition_snapshot(&root)?, snapshot);

    drop(root);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn sortition_preview_rejects_malformed_counts_without_mutation() -> Result<()> {
    let path = unique_temp_dir("rustaxa_consensus_dag_transaction_sortition_counts");
    let storage = Arc::new(Storage::new(Config::new(path.clone()))?);
    let root = DagTransactionService::restore(storage.clone(), service_config())?;
    let snapshot = sortition_snapshot(&root)?;

    let error = root
        .preview_finalized_period(DagTransactionSortitionFinalizationRequest {
            period: 1,
            efficiency_counts: PeriodEfficiencyCounts {
                has_pivot: true,
                unique_transactions: 4,
                total_dag_transaction_refs: 3,
            },
            non_empty_pbft_chain_size: 1,
        })
        .expect_err("malformed counts must be rejected");
    assert!(
        error
            .to_string()
            .contains("unique transactions (4) exceed total DAG transaction references (3)")
    );
    assert_eq!(sortition_snapshot(&root)?, snapshot);

    drop(root);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}
