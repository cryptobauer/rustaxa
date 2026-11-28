//! Checks pack execution, cursor cleanup and another proposership.

use super::*;

#[test]
fn proposer_pack_estimate_interval_is_unlocked_and_finalizes_natively() -> Result<()> {
    let path = unique_temp_dir("rustaxa_consensus_dag_transaction_pack_estimate");
    let storage = Arc::new(Storage::new(Config::new(path.clone()))?);
    let root = DagTransactionService::restore(storage.clone(), service_config())?;
    let session_id = 41;
    install_pack_session(&root, session_id)?;
    let envelope = insert_pack_transaction(
        &root,
        &SigningKey::from_slice(&[0x47; 32]).expect("valid test signing key"),
    )?;

    let prepared = root.prepare_proposer_pack(DagProposerPackPrepareRequest {
        session_id,
        network_throttled: false,
        min_transaction_gas: 21_000,
        estimate_gas_limit: 0,
        last_block_number: 10,
    })?;
    assert_eq!(
        prepared.session.action,
        DagProposerSessionAction::PackTransactions
    );
    assert_eq!(prepared.estimate_requests.len(), 1);
    assert_eq!(prepared.estimate_requests[0].hash, envelope.hash);
    assert_eq!(
        prepared.estimate_requests[0].sender,
        envelope.sender.expect("test sender")
    );

    // The external EVM interval owns no DAG, transaction, or packing guard.
    assert!(root.lock_transaction()?.transaction_packing.is_active()?);

    let completed = root.finalize_proposer_pack(
        session_id,
        vec![TransactionPackingEstimate {
            hash: envelope.hash,
            gas_used: 21_000,
            last_block_number: 10,
            result_rlp: vec![0xC0],
        }],
    )?;
    assert_eq!(completed.session.action, DagProposerSessionAction::StartVdf);
    assert_eq!(
        completed.session.selected_transaction_hashes,
        vec![envelope.hash]
    );
    {
        let transaction = root.lock_transaction()?;
        assert!(!transaction.transaction_packing.is_active()?);
        assert_eq!(
            transaction
                .sidecar
                .gas_estimation_cache_get(envelope.hash, 0)?
                .expect("estimate cache entry")
                .gas_used,
            21_000
        );
    }
    assert!(root.abort_proposer_pack(session_id)?);

    install_pack_session(&root, 42)?;
    let cached = root.prepare_proposer_pack(DagProposerPackPrepareRequest {
        session_id: 42,
        network_throttled: false,
        min_transaction_gas: 21_000,
        estimate_gas_limit: 0,
        last_block_number: 10,
    })?;
    assert!(cached.estimate_requests.is_empty());
    assert_eq!(cached.session.action, DagProposerSessionAction::StartVdf);
    assert_eq!(
        cached.session.selected_transaction_hashes,
        vec![envelope.hash]
    );
    assert!(!root.lock_transaction()?.transaction_packing.is_active()?);
    assert!(root.abort_proposer_pack(42)?);
    drop(root);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn proposer_pack_terminal_and_failure_paths_clean_exact_cursors() -> Result<()> {
    let path = unique_temp_dir("rustaxa_consensus_dag_transaction_pack_cleanup");
    let storage = Arc::new(Storage::new(Config::new(path.clone()))?);
    let root = DagTransactionService::restore(storage.clone(), service_config())?;

    install_pack_session(&root, 51)?;
    let throttled = root.prepare_proposer_pack(DagProposerPackPrepareRequest {
        session_id: 51,
        network_throttled: true,
        min_transaction_gas: 21_000,
        estimate_gas_limit: 0,
        last_block_number: 0,
    })?;
    assert_eq!(throttled.session.action, DagProposerSessionAction::Complete);
    assert!(!root.lock_transaction()?.transaction_packing.is_active()?);
    assert!(!root.abort_proposer_pack(51)?);

    install_pack_session(&root, 52)?;
    root.lock_dag()?.proposer_retry_states.insert(
        [2; 32],
        DagProposerRetryState {
            last_propose_level: 99,
            retry_count: 7,
            max_retry_count: 20,
        },
    );
    let empty = root.prepare_proposer_pack(DagProposerPackPrepareRequest {
        session_id: 52,
        network_throttled: false,
        min_transaction_gas: 21_000,
        estimate_gas_limit: 0,
        last_block_number: 0,
    })?;
    assert_eq!(empty.session.action, DagProposerSessionAction::Complete);
    assert!(empty.estimate_requests.is_empty());
    assert!(!root.lock_transaction()?.transaction_packing.is_active()?);
    {
        let dag = root.lock_dag()?;
        let retry = dag
            .proposer_retry_states
            .get(&[2; 32])
            .expect("matching proposer retry state");
        assert_eq!(retry.last_propose_level, 1);
        assert_eq!(retry.retry_count, 0);
        assert!(!dag.proposer_sessions.contains_key(&52));
    }

    install_pack_session(&root, 53)?;
    insert_pack_transaction(
        &root,
        &SigningKey::from_slice(&[0x48; 32]).expect("valid test signing key"),
    )?;
    let prepared = root.prepare_proposer_pack(DagProposerPackPrepareRequest {
        session_id: 53,
        network_throttled: false,
        min_transaction_gas: 21_000,
        estimate_gas_limit: 0,
        last_block_number: 0,
    })?;
    assert_eq!(prepared.estimate_requests.len(), 1);
    let error = root
        .finalize_proposer_pack(53, Vec::new())
        .expect_err("estimate count mismatch must terminate the composed task");
    assert!(error.to_string().contains("TM_RUNTIME_PACK_FINALIZE"));
    assert!(!root.lock_transaction()?.transaction_packing.is_active()?);
    assert!(!root.abort_proposer_pack(53)?);

    install_pack_session(&root, 54)?;
    let prepared = root.prepare_proposer_pack(DagProposerPackPrepareRequest {
        session_id: 54,
        network_throttled: false,
        min_transaction_gas: 21_000,
        estimate_gas_limit: 0,
        last_block_number: 0,
    })?;
    let wrong_hash = root
        .finalize_proposer_pack(
            54,
            vec![TransactionPackingEstimate {
                hash: H256::repeat_byte(0x54),
                gas_used: 21_000,
                last_block_number: 0,
                result_rlp: vec![0xC0],
            }],
        )
        .expect_err("estimate hash mismatch must terminate the composed task");
    assert_eq!(prepared.estimate_requests.len(), 1);
    assert!(format!("{wrong_hash:#}").contains("TM_RUNTIME_PACK_FINALIZE_HASH_MISMATCH"));
    assert!(!root.lock_transaction()?.transaction_packing.is_active()?);
    assert!(!root.abort_proposer_pack(54)?);

    install_pack_session(&root, 55)?;
    root.lock_dag()?
        .proposer_sessions
        .get_mut(&55)
        .expect("installed proposer cursor")
        .action = DagProposerSessionAction::CollectFinalChainFacts;
    let wrong_stage = root
        .prepare_proposer_pack(DagProposerPackPrepareRequest {
            session_id: 55,
            network_throttled: true,
            min_transaction_gas: 21_000,
            estimate_gas_limit: 0,
            last_block_number: 0,
        })
        .expect_err("wrong DAG stage must remove only its cursor");
    assert!(
        wrong_stage
            .to_string()
            .contains("DAG_PROPOSER_PACK_SESSION_WRONG_STAGE")
    );
    assert!(!root.abort_proposer_pack(55)?);

    install_pack_session(&root, 56)?;
    let declared = root.prepare_proposer_pack(DagProposerPackPrepareRequest {
        session_id: 56,
        network_throttled: false,
        min_transaction_gas: 21_000,
        estimate_gas_limit: 21_000,
        last_block_number: 0,
    })?;
    assert!(declared.estimate_requests.is_empty());
    assert_eq!(declared.session.action, DagProposerSessionAction::StartVdf);
    assert!(!root.lock_transaction()?.transaction_packing.is_active()?);
    assert!(root.abort_proposer_pack(56)?);
    assert!(!root.abort_proposer_pack(999)?);

    drop(root);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn proposer_pack_preserves_other_proposer_owner_and_rejects_malformed_queue_rlp() -> Result<()> {
    let path = unique_temp_dir("rustaxa_consensus_dag_transaction_pack_owner");
    let storage = Arc::new(Storage::new(Config::new(path.clone()))?);
    let root = DagTransactionService::restore(storage.clone(), service_config())?;

    install_pack_session(&root, 61)?;
    insert_pack_transaction(
        &root,
        &SigningKey::from_slice(&[0x61; 32]).expect("valid test signing key"),
    )?;
    {
        let params = root.lock_dag()?.proposer_pack_parameters(61)?;
        root.lock_transaction()?.prepare_proposer_pack(
            TransactionPackingOwner::DagProposer(777),
            params,
            21_000,
            0,
            0,
        )?;
    }
    let collision = root
        .prepare_proposer_pack(DagProposerPackPrepareRequest {
            session_id: 61,
            network_throttled: false,
            min_transaction_gas: 21_000,
            estimate_gas_limit: 0,
            last_block_number: 0,
        })
        .expect_err("another proposer must prevent DAG packing");
    assert!(
        format!("{collision:#}").contains("TM_RUNTIME_PACK_SESSION_ALREADY_ACTIVE"),
        "unexpected collision error: {collision:#}"
    );
    {
        let mut transaction = root.lock_transaction()?;
        assert!(transaction.transaction_packing.is_active()?);
        assert!(transaction.abort_proposer_pack(TransactionPackingOwner::DagProposer(777))?);
    }
    assert!(!root.abort_proposer_pack(61)?);

    install_pack_session(&root, 62)?;
    root.lock_transaction()?.queue.insert(
        TransactionQueueEntry {
            hash: H256::repeat_byte(0x62),
            sender: H160::repeat_byte(0x62),
            nonce: U256::zero(),
            gas_price: U256::one(),
            gas: 21_000,
            data_size: 0,
            rlp: vec![0xFF],
            last_block_number: 0,
        },
        true,
    )?;
    let malformed = root
        .prepare_proposer_pack(DagProposerPackPrepareRequest {
            session_id: 62,
            network_throttled: false,
            min_transaction_gas: 21_000,
            estimate_gas_limit: 0,
            last_block_number: 0,
        })
        .expect_err("malformed queue payload must fail before returning an executor request");
    assert!(
        malformed
            .to_string()
            .contains("TM_RUNTIME_PACK_CANDIDATE_ENVELOPE_INSPECT_FAILED")
    );
    assert!(!root.lock_transaction()?.transaction_packing.is_active()?);
    assert!(!root.abort_proposer_pack(62)?);

    drop(root);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}
