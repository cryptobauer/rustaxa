//! Checks owner restoration, read snapshots, and error precedence.

use super::*;

#[test]
fn restore_publishes_all_siblings_with_one_storage_owner() -> Result<()> {
    let path = unique_temp_dir("rustaxa_consensus_dag_transaction_root");
    let storage = Arc::new(Storage::new(Config::new(path.clone()))?);
    let root = DagTransactionService::restore(storage.clone(), service_config())?;

    let (dag, transaction) = root.lock_dag_and_transaction()?;
    assert!(Arc::ptr_eq(&dag.storage, &storage));
    assert!(Arc::ptr_eq(&transaction.storage, &storage));
    assert_eq!(dag.state.vertex_count(), 1);
    assert_eq!(transaction.sidecar.transaction_count(), 0);
    drop(transaction);
    drop(dag);
    assert_eq!(
        root.lock_sortition()?.current_params().vrf.threshold_upper,
        0x100
    );

    drop(root);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn dag_query_tasks_return_owned_lock_consistent_domain_snapshots() -> Result<()> {
    let path = unique_temp_dir("rustaxa_consensus_dag_query_tasks");
    let storage = Arc::new(Storage::new(Config::new(path.clone()))?);
    let root = DagTransactionService::restore(storage.clone(), service_config())?;
    let genesis = service_config().dag.genesis_hash;

    let status = root.dag_runtime_status()?;
    assert_eq!(status.vertex_count, 1);
    assert_eq!(status.edge_count, 0);
    assert_eq!(status.max_level, 0);
    assert_eq!(status.period, 0);
    assert_eq!(status.anchors.current, genesis);
    assert_eq!(
        root.dag_metrics()?,
        DagMetricsSnapshot {
            vertex_count: 1,
            ..DagMetricsSnapshot::default()
        }
    );

    let non_finalized = root.dag_non_finalized_index()?;
    let summary = root.dag_non_finalized_summary()?;
    assert!(non_finalized.levels.is_empty());
    assert_eq!(summary.levels, 0);
    assert_eq!(summary.blocks, 0);

    let validation = root.dag_validate_references(1, genesis, Vec::new())?;
    assert!(validation.ok);
    assert_eq!(validation.expected_level, 1);
    assert!(root.dag_is_block_known(genesis)?);

    let sync = root.dag_non_finalized_sync(Vec::new())?;
    assert_eq!(sync.period, 0);
    assert!(sync.storage.blocks.is_empty());
    assert!(sync.storage.transactions.is_empty());
    assert!(
        root.dag_graphviz(DagGraphView::Complete)?
            .contains("digraph")
    );

    let malformed_hash = H256::repeat_byte(3);
    root.lock_dag()?.state.add_block(DagManagerBlock {
        hash: malformed_hash,
        pivot: genesis,
        tips: Vec::new(),
        level: 1,
        difficulty: 1,
    })?;
    assert_eq!(
        root.dag_metrics()?,
        DagMetricsSnapshot {
            vertex_count: 2,
            max_level: 1,
            non_finalized_levels: 1,
            ..DagMetricsSnapshot::default()
        }
    );
    save_dag_block_to_storage(storage.as_ref(), malformed_hash, 1, 0, &[0x80])?;
    let error = root
        .dag_non_finalized_sync(Vec::new())
        .expect_err("malformed selected block must fail the complete sync snapshot");
    assert!(
        error
            .to_string()
            .contains("DAG_RUNTIME_SYNC_STORAGE_PAYLOAD")
    );

    drop(root);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn restore_is_restart_safe_and_keeps_initial_mapping_idempotent() -> Result<()> {
    let path = unique_temp_dir("rustaxa_consensus_dag_transaction_restart");
    let storage = Arc::new(Storage::new(Config::new(path.clone()))?);

    for _ in 0..2 {
        let root = DagTransactionService::restore(storage.clone(), service_config())?;
        assert_eq!(root.lock_dag()?.state.vertex_count(), 1);
        assert!(!ensure_proposal_period_mapping(storage.as_ref(), 100, 0)?);
        drop(root);
    }

    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn restore_preserves_transaction_then_dag_then_sortition_error_precedence() -> Result<()> {
    let transaction_path = unique_temp_dir("rustaxa_consensus_dag_transaction_order_transaction");
    let transaction_storage = Arc::new(Storage::new(Config::new(transaction_path.clone()))?);
    let mut invalid_transaction = service_config();
    invalid_transaction.transaction.gas_pricer_config.percentile = 101;
    invalid_transaction.dag.genesis_hash = H256::zero();
    invalid_transaction.sortition.computation_interval = 11;
    let transaction_error =
        DagTransactionService::restore(transaction_storage.clone(), invalid_transaction)
            .err()
            .expect("transaction configuration must fail first");
    assert!(transaction_error.to_string().contains("percentile"));
    drop(transaction_storage);
    std::fs::remove_dir_all(transaction_path)?;

    let dag_path = unique_temp_dir("rustaxa_consensus_dag_transaction_order_dag");
    let dag_storage = Arc::new(Storage::new(Config::new(dag_path.clone()))?);
    let mut invalid_dag = service_config();
    invalid_dag.dag.genesis_hash = H256::zero();
    invalid_dag.sortition.computation_interval = 11;
    let dag_error = DagTransactionService::restore(dag_storage.clone(), invalid_dag)
        .err()
        .expect("DAG configuration must fail before sortition");
    assert!(dag_error.to_string().contains("nonzero genesis"));
    drop(dag_storage);
    std::fs::remove_dir_all(dag_path)?;

    let sortition_path = unique_temp_dir("rustaxa_consensus_dag_transaction_order_sortition");
    let sortition_storage = Arc::new(Storage::new(Config::new(sortition_path.clone()))?);
    let mut invalid_sortition = service_config();
    invalid_sortition.sortition.computation_interval = 11;
    let sortition_error =
        DagTransactionService::restore(sortition_storage.clone(), invalid_sortition)
            .err()
            .expect("sortition configuration must fail last");
    assert!(
        sortition_error
            .to_string()
            .contains("SORTITION_STORAGE_CREATE_RUNTIME")
    );
    drop(sortition_storage);
    std::fs::remove_dir_all(sortition_path)?;
    Ok(())
}
