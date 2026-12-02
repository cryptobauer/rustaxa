//! Checks proposer recovery, stale retry and cleanup after lock failures.

use super::*;

#[test]
fn proposer_pack_dag_poison_cleans_only_the_matching_transaction_owner() -> Result<()> {
    fn poison_dag(root: &DagTransactionService) {
        std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    let _guard = root.lock_dag().expect("DAG lock before poisoning");
                    panic!("poison DAG lock");
                })
                .join()
                .expect_err("DAG poison thread must panic");
        });
    }

    let finalize_path = unique_temp_dir("rustaxa_consensus_pack_finalize_dag_poison");
    let finalize_storage = Arc::new(Storage::new(Config::new(finalize_path.clone()))?);
    let finalize_root = DagTransactionService::restore(finalize_storage.clone(), service_config())?;
    install_pack_session(&finalize_root, 71)?;
    insert_pack_transaction(
        &finalize_root,
        &SigningKey::from_slice(&[0x71; 32]).expect("valid test signing key"),
    )?;
    let prepared = finalize_root.prepare_proposer_pack(DagProposerPackPrepareRequest {
        session_id: 71,
        network_throttled: false,
        min_transaction_gas: 21_000,
        estimate_gas_limit: 0,
        last_block_number: 0,
    })?;
    assert_eq!(prepared.estimate_requests.len(), 1);
    poison_dag(&finalize_root);
    let finalize_error = finalize_root
        .finalize_proposer_pack(71, Vec::new())
        .expect_err("poisoned DAG must reject finalize");
    assert!(
        finalize_error
            .to_string()
            .contains("DAG_TRANSACTION_SERVICE_DAG_LOCK_POISONED")
    );
    assert!(
        !finalize_root
            .lock_transaction()?
            .transaction_packing
            .is_active()?
    );
    drop(finalize_root);
    drop(finalize_storage);
    std::fs::remove_dir_all(finalize_path)?;

    let abort_path = unique_temp_dir("rustaxa_consensus_pack_abort_dag_poison");
    let abort_storage = Arc::new(Storage::new(Config::new(abort_path.clone()))?);
    let abort_root = DagTransactionService::restore(abort_storage.clone(), service_config())?;
    install_pack_session(&abort_root, 72)?;
    insert_pack_transaction(
        &abort_root,
        &SigningKey::from_slice(&[0x72; 32]).expect("valid test signing key"),
    )?;
    let prepared = abort_root.prepare_proposer_pack(DagProposerPackPrepareRequest {
        session_id: 72,
        network_throttled: false,
        min_transaction_gas: 21_000,
        estimate_gas_limit: 0,
        last_block_number: 0,
    })?;
    assert_eq!(prepared.estimate_requests.len(), 1);
    poison_dag(&abort_root);
    let abort_error = abort_root
        .abort_proposer_pack(72)
        .expect_err("poisoned DAG must reject abort");
    assert!(
        abort_error
            .to_string()
            .contains("DAG_TRANSACTION_SERVICE_DAG_LOCK_POISONED")
    );
    assert!(
        !abort_root
            .lock_transaction()?
            .transaction_packing
            .is_active()?
    );
    drop(abort_root);
    drop(abort_storage);
    std::fs::remove_dir_all(abort_path)?;

    let other_proposer_path = unique_temp_dir("rustaxa_consensus_pack_other_proposer_dag_poison");
    let other_proposer_storage = Arc::new(Storage::new(Config::new(other_proposer_path.clone()))?);
    let other_proposer_root =
        DagTransactionService::restore(other_proposer_storage.clone(), service_config())?;
    install_pack_session(&other_proposer_root, 73)?;
    insert_pack_transaction(
        &other_proposer_root,
        &SigningKey::from_slice(&[0x73; 32]).expect("valid test signing key"),
    )?;
    {
        let params = other_proposer_root
            .lock_dag()?
            .proposer_pack_parameters(73)?;
        other_proposer_root
            .lock_transaction()?
            .prepare_proposer_pack(
                TransactionPackingOwner::DagProposer(777),
                params,
                21_000,
                0,
                0,
            )?;
    }
    poison_dag(&other_proposer_root);
    other_proposer_root
        .abort_proposer_pack(73)
        .expect_err("poisoned DAG must reject proposer collision cleanup");
    {
        let mut transaction = other_proposer_root.lock_transaction()?;
        assert!(transaction.transaction_packing.is_active()?);
        assert!(transaction.abort_proposer_pack(TransactionPackingOwner::DagProposer(777))?);
    }
    drop(other_proposer_root);
    drop(other_proposer_storage);
    std::fs::remove_dir_all(other_proposer_path)?;
    Ok(())
}

#[test]
fn final_chain_composed_proposer_owns_pressure_params_and_stale_retry() -> Result<()> {
    let path = unique_temp_dir("rustaxa_consensus_dag_proposer_final_chain_composition");
    let storage = Arc::new(Storage::new(Config::new(path.clone()))?);
    let mut config = service_config();
    config.sortition.params.vrf.threshold_upper = u16::MAX;
    let root = DagTransactionService::restore(storage.clone(), config)?;
    let final_chain = final_chain_with_proposer(storage.clone(), proposer_address());

    let empty_id = root.begin_proposer_session(proposer_begin_input())?;
    let empty = report_proposer_facts_and_vrf(&root, empty_id, &final_chain)?;
    assert_eq!(
        empty.reason_code,
        DAG_PROPOSER_REASON_TRANSACTION_POOL_EMPTY
    );

    insert_pack_transaction(
        &root,
        &SigningKey::from_slice(&[0x71; 32]).expect("transaction signing key"),
    )?;
    let sidecar_rlp = signed_legacy_transaction_rlp(&SigningKey::from_slice(&[0x72; 32])?);
    root.lock_transaction()?
        .sidecar
        .insert_non_finalized(keccak256(&sidecar_rlp), sidecar_rlp)?;
    let mut limited_input = proposer_begin_input();
    limited_input.max_non_finalized_transactions = 0;
    let limited_id = root.begin_proposer_session(limited_input)?;
    let limited = report_proposer_facts_and_vrf(&root, limited_id, &final_chain)?;
    assert_eq!(
        limited.reason_code,
        crate::dag::DAG_PROPOSER_REASON_NON_FINALIZED_TRANSACTION_LIMIT
    );

    let session_id = root.begin_proposer_session(proposer_begin_input())?;
    let pack = report_proposer_facts_and_vrf(&root, session_id, &final_chain)?;
    assert_eq!(pack.action, DagProposerSessionAction::PackTransactions);
    assert_eq!(pack.vote_count, 10);
    assert_eq!(pack.max_vote_count, 30);

    let wrong_stage =
        root.report_proposer_final_chain_facts_with_final_chain(session_id, &final_chain)?;
    assert_eq!(wrong_stage.status, 2);
    assert!(
        wrong_stage
            .error_code
            .contains("DAG_PROPOSER_SESSION_UNEXPECTED_FINAL_CHAIN_FACTS_REPORT")
    );

    let drift_id = root.begin_proposer_session(proposer_begin_input())?;
    let period = root.next_proposer_session(drift_id)?.proposal_period;
    let drift = root
        .report_proposer_final_chain_facts_with_final_chain_hook(drift_id, &final_chain, || {
            storage
                .metadata()
                .write_sortition_params_change(
                    period,
                    &SortitionParamsChange {
                        period,
                        interval_efficiency: 5_000,
                        threshold_upper: 1_234,
                    }
                    .to_rlp_bytes(),
                )
                .expect("sortition drift row");
        })
        .expect_err("changed exact params must request retry without advancement");
    assert!(
        drift
            .to_string()
            .contains("DAG_PROPOSER_SESSION_SORTITION_PARAMS_STALE_RETRY")
    );
    assert_eq!(
        root.next_proposer_session(drift_id)?.action,
        DagProposerSessionAction::CollectFinalChainFacts
    );

    drop(final_chain);
    drop(root);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn final_chain_composed_proposer_failure_cleans_only_matching_cursor() -> Result<()> {
    let path = unique_temp_dir("rustaxa_consensus_dag_proposer_final_chain_failure");
    let storage = Arc::new(Storage::new(Config::new(path.clone()))?);
    let root = DagTransactionService::restore(storage.clone(), service_config())?;
    let final_chain = final_chain_with_proposer(storage.clone(), proposer_address());
    let first = root.begin_proposer_session(proposer_begin_input())?;
    let second = root.begin_proposer_session(proposer_begin_input())?;

    storage.final_chain().write_conformance_lookup_rows(
        1,
        &[1],
        99,
        H256::zero(),
        &[],
        H256::zero(),
        &[],
        H256::zero(),
        &[],
        99,
        &[],
    )?;
    let read_error = root
        .report_proposer_final_chain_facts_with_final_chain(first, &final_chain)
        .expect_err("invalid FinalChain head must fail after the initial sortition lookup");
    assert!(
        read_error
            .to_string()
            .contains("final_chain_meta/LAST_NUMBER")
    );
    assert!(
        root.next_proposer_session(first)?
            .error_code
            .contains("DAG_PROPOSER_SESSION_NOT_STARTED")
    );
    assert_eq!(
        root.next_proposer_session(second)?.action,
        DagProposerSessionAction::CollectFinalChainFacts
    );

    let malformed = root.begin_proposer_session(proposer_begin_input())?;
    let period = root.next_proposer_session(malformed)?.proposal_period;
    storage
        .metadata()
        .write_sortition_params_change(period, &[0x80])?;
    let lookup_error = root
        .report_proposer_final_chain_facts_with_final_chain(malformed, &final_chain)
        .expect_err("malformed initial sortition row must fail and clean its cursor");
    assert!(
        format!("{lookup_error:#}")
            .contains("DAG_PROPOSER_SESSION_SORTITION_PARAMS_INITIAL_LOOKUP")
    );
    assert!(
        root.next_proposer_session(malformed)?
            .error_code
            .contains("DAG_PROPOSER_SESSION_NOT_STARTED")
    );

    drop(final_chain);
    drop(root);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn aborted_proposer_session_allows_clean_restart() -> Result<()> {
    let path = unique_temp_dir("rustaxa_consensus_dag_proposer_abort_restart");
    let storage = Arc::new(Storage::new(Config::new(path.clone()))?);
    let root = DagTransactionService::restore(storage.clone(), service_config())?;
    let stopped = root.begin_proposer_session(proposer_begin_input())?;
    assert!(root.abort_proposer_session(stopped)?);
    assert!(!root.abort_proposer_session(stopped)?);

    let restarted = root.begin_proposer_session(proposer_begin_input())?;
    assert_ne!(restarted, stopped);
    assert_eq!(
        root.next_proposer_session(restarted)?.action,
        DagProposerSessionAction::CollectFinalChainFacts
    );

    drop(root);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}
