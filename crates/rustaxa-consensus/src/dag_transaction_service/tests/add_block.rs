//! Checks atomic DAG and transaction publication and failure cleanup.

use std::borrow::Cow;

use super::*;

#[test]
fn add_block_commits_once_and_restores_native_state() -> Result<()> {
    let path = unique_temp_dir("rustaxa_consensus_dag_transaction_add_block");
    let storage = Arc::new(Storage::new(Config::new(path.clone()))?);
    let root = DagTransactionService::restore(storage.clone(), service_config())?;
    let block_rlp = composed_add_block_rlp(H256::repeat_byte(1), 1, &[]);

    let preparation = root.prepare_add_block(add_block_request(block_rlp.clone(), true))?;
    assert!(preparation.accepted);
    assert_ne!(preparation.cursor_id, 0);
    assert!(preparation.account_requests.is_empty());
    let report = root.complete_add_block(DagAddBlockCompletion {
        cursor_id: preparation.cursor_id,
        account_nonce_facts: Vec::new(),
    })?;
    assert!(report.accepted);
    assert!(report.emit_verified);
    assert!(report.gossip);
    assert_eq!(report.counters.dag_blocks, 1);
    assert_eq!(root.lock_dag()?.state.vertex_count(), 2);

    let duplicate = root.prepare_add_block(add_block_request(block_rlp, true))?;
    assert!(duplicate.accepted);
    assert!(duplicate.duplicate);
    assert_eq!(duplicate.cursor_id, 0);
    drop(root);
    drop(storage);

    let storage = Arc::new(Storage::new(Config::new(path.clone()))?);
    let restored = DagTransactionService::restore(storage.clone(), service_config())?;
    assert_eq!(restored.lock_dag()?.state.vertex_count(), 2);
    assert_eq!(restored.lock_dag()?.persistence_counters()?.dag_blocks, 1);
    drop(restored);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn add_block_reuses_only_facts_bound_to_the_transaction_bytes() -> Result<()> {
    let path = unique_temp_dir("rustaxa_consensus_dag_transaction_reuse_decoded");
    let storage = Arc::new(Storage::new(Config::new(path.clone()))?);
    let root = DagTransactionService::restore(storage.clone(), service_config())?;
    let transaction_rlp = signed_legacy_transaction_rlp(&SigningKey::from_slice(&[0x42; 32])?);
    let envelope = LegacyTransactionEnvelope::decode(&transaction_rlp)?;
    let hint = [Cow::Owned(DecodedDagTransaction::decode(&transaction_rlp)?)];
    let other_hash = H256::repeat_byte(0x77);
    let request = |block_hash, payload_hash, transaction_rlp| {
        let block_rlp = composed_add_block_rlp(H256::repeat_byte(1), 1, &[block_hash]);
        DagAddBlockPrepareRequest {
            expected_hash: keccak256(&block_rlp),
            block_rlp,
            validate_hash: true,
            save: true,
            proposed: false,
            transactions: vec![DagAddBlockTransactionPayload {
                hash: payload_hash,
                transaction_rlp,
            }],
        }
    };
    let sender = envelope.sender.unwrap();
    let (report, _) = root.submit_decoded_public_transaction(
        envelope.clone(),
        PublicTransactionRules {
            expected_chain_id: 2999,
            maximum_gas_limit: 30_000_000,
            minimum_gas_price: U256::zero(),
            last_block_number: 0,
            cornus_active: false,
        },
        PublicTransactionFinalChainFacts {
            sender: sender.0,
            account_found: true,
            account_nonce: U256::zero(),
            account_balance: U256::MAX,
            finalized_period: None,
        },
    )?;
    assert!(report.accepted);
    assert_eq!(
        root.lock_transaction()?
            .queue
            .signed_proposal_facts(envelope.hash, &transaction_rlp),
        Some((envelope.nonce, sender))
    );
    let mut local = request(envelope.hash, envelope.hash, transaction_rlp.clone());
    local.proposed = true;
    use crate::dag_transaction_service::add_block::FALLBACK_DECODES;
    FALLBACK_DECODES.set(0);
    let prepared = root.prepare_add_block(local)?;
    assert_eq!(FALLBACK_DECODES.get(), 0);
    assert_eq!(prepared.account_requests[0].sender, sender);
    assert!(root.abort_add_block(prepared.cursor_id)?);
    let mut changed = request(envelope.hash, envelope.hash, vec![0xff]);
    changed.proposed = true;
    changed.block_rlp =
        composed_add_block_rlp(H256::repeat_byte(1), 1, &[envelope.hash, other_hash]);
    changed.expected_hash = keccak256(&changed.block_rlp);
    changed.transactions.push(DagAddBlockTransactionPayload {
        hash: envelope.hash,
        transaction_rlp: vec![],
    });
    assert_eq!(
        root.prepare_add_block(changed).unwrap_err().to_string(),
        "DAG_ADD_BLOCK_PREPARE_TRANSACTION_DECODE"
    );
    assert_eq!(FALLBACK_DECODES.get(), 1);
    for (block_hash, payload_hash, bytes, expected_error) in [
        (
            envelope.hash,
            other_hash,
            vec![0xc0],
            "DAG_ADD_BLOCK_PREPARE_TRANSACTION_ORDER_MISMATCH",
        ),
        (
            envelope.hash,
            envelope.hash,
            vec![0xc0],
            "DAG_ADD_BLOCK_PREPARE_TRANSACTION_DECODE",
        ),
        (
            other_hash,
            other_hash,
            transaction_rlp.clone(),
            "DAG_ADD_BLOCK_PREPARE_TRANSACTION_HASH_MISMATCH",
        ),
    ] {
        let reused_error = root
            .prepare_add_block_with_decoded_transactions(
                request(block_hash, payload_hash, bytes.clone()),
                &hint,
            )
            .expect_err("invalid transaction must fail preparation");
        let direct_error = root
            .prepare_add_block(request(block_hash, payload_hash, bytes))
            .expect_err("direct preparation must return the same error");
        assert_eq!(reused_error.to_string(), expected_error);
        assert_eq!(direct_error.to_string(), expected_error);
    }

    let signed = rlp::Rlp::new(&transaction_rlp);
    let mut without_signature = RlpStream::new_list(9);
    for field in 0..7 {
        without_signature.append_raw(signed.at(field)?.as_raw(), 1);
    }
    without_signature
        .append(&U256::zero())
        .append(&U256::zero());
    let without_signature = without_signature.out().to_vec();
    let unsigned = DecodedDagTransaction::decode(&without_signature)?;
    let error = root
        .prepare_add_block_with_decoded_transactions(
            request(unsigned.hash(), unsigned.hash(), without_signature),
            &[Cow::Owned(unsigned)],
        )
        .expect_err("the original sender check must reject");
    assert_eq!(
        error.to_string(),
        "DAG_ADD_BLOCK_PREPARE_TRANSACTION_SENDER_MISSING"
    );

    let prepared = root.prepare_add_block_with_decoded_transactions(
        request(envelope.hash, envelope.hash, transaction_rlp.clone()),
        &hint,
    )?;
    let account = &prepared.account_requests[0];
    assert_eq!(account.input_index, 0);
    assert_eq!(Some(account.sender), envelope.sender);
    {
        let dag = root.lock_dag()?;
        let session = dag
            .pending_add_block
            .as_ref()
            .context("pending DAG publication")?;
        assert_eq!(
            session.transactions[0].transaction_nonce,
            envelope.nonce.to_big_endian()
        );
    }
    let report = root.complete_add_block(DagAddBlockCompletion {
        cursor_id: prepared.cursor_id,
        account_nonce_facts: vec![DagAddBlockAccountNonceFact {
            input_index: 0,
            account_nonce: envelope.nonce,
        }],
    })?;
    assert!(report.accepted);
    assert_eq!(
        storage.transaction().rlp(envelope.hash)?,
        Some(transaction_rlp)
    );

    drop(root);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn add_block_commit_failure_retains_cursor_and_publishes_neither_state() -> Result<()> {
    let path = unique_temp_dir("rustaxa_consensus_dag_transaction_commit_failure");
    let storage = Arc::new(Storage::new(Config::new(path.clone()))?);
    let root = DagTransactionService::restore(storage.clone(), service_config())?;
    let transaction_rlp = signed_legacy_transaction_rlp(
        &SigningKey::from_slice(&[0x42; 32]).expect("valid test signing key"),
    );
    let envelope = LegacyTransactionEnvelope::decode(&transaction_rlp)?;
    let sender = envelope.sender.context("test transaction sender")?;
    root.lock_transaction()?.queue.insert(
        TransactionQueueEntry {
            hash: envelope.hash,
            sender,
            nonce: envelope.nonce,
            gas_price: envelope.gas_price,
            gas: envelope.gas,
            data_size: envelope.data.len() as u64,
            rlp: transaction_rlp.clone(),
            last_block_number: 0,
        },
        true,
    )?;
    let block_rlp = composed_add_block_rlp(
        H256::repeat_byte(1),
        1,
        std::slice::from_ref(&envelope.hash),
    );
    let preparation = root.prepare_add_block(DagAddBlockPrepareRequest {
        expected_hash: keccak256(&block_rlp),
        block_rlp,
        validate_hash: true,
        save: true,
        proposed: false,
        transactions: vec![DagAddBlockTransactionPayload {
            hash: envelope.hash,
            transaction_rlp: transaction_rlp.clone(),
        }],
    })?;
    assert_eq!(preparation.account_requests.len(), 1);
    assert_eq!(preparation.account_requests[0].sender, sender);

    let error = root
        .complete_add_block_with_commit(
            DagAddBlockCompletion {
                cursor_id: preparation.cursor_id,
                account_nonce_facts: vec![DagAddBlockAccountNonceFact {
                    input_index: 0,
                    account_nonce: U256::zero(),
                }],
            },
            |_storage, _batch| Err(anyhow!("injected commit failure")),
        )
        .expect_err("the injected durable commit must fail");
    assert!(error.to_string().contains("DAG_ADD_BLOCK_BATCH_COMMIT"));
    {
        let (dag, transaction) = root.lock_dag_and_transaction()?;
        assert_eq!(dag.state.vertex_count(), 1);
        assert_eq!(dag.persistence_counters()?.dag_blocks, 0);
        assert_eq!(
            dag.pending_add_block
                .as_ref()
                .map(|session| session.cursor_id),
            Some(preparation.cursor_id)
        );
        assert_eq!(transaction.sidecar.transaction_count(), 0);
        assert!(transaction.queue.contains(envelope.hash));
        assert!(!transaction.sidecar.contains_non_finalized(envelope.hash));
    }
    assert!(storage.transaction().rlp(envelope.hash)?.is_none());

    let report = root.complete_add_block(DagAddBlockCompletion {
        cursor_id: preparation.cursor_id,
        account_nonce_facts: vec![DagAddBlockAccountNonceFact {
            input_index: 0,
            account_nonce: U256::zero(),
        }],
    })?;
    assert_eq!(report.counters.dag_blocks, 1);
    assert_eq!(report.queue_erased, vec![envelope.hash]);
    assert_eq!(root.lock_dag()?.state.vertex_count(), 2);
    {
        let transaction_state = root.lock_transaction()?;
        assert_eq!(transaction_state.sidecar.transaction_count(), 1);
        assert!(!transaction_state.queue.contains(envelope.hash));
        assert!(
            transaction_state
                .sidecar
                .contains_non_finalized(envelope.hash)
        );
    }
    assert_eq!(
        storage.transaction().rlp(envelope.hash)?,
        Some(transaction_rlp)
    );
    drop(root);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn add_block_cursor_rejects_overlap_and_abort_is_stale_safe() -> Result<()> {
    let path = unique_temp_dir("rustaxa_consensus_dag_transaction_cursor");
    let storage = Arc::new(Storage::new(Config::new(path.clone()))?);
    let root = DagTransactionService::restore(storage.clone(), service_config())?;
    let block_rlp = composed_add_block_rlp(H256::repeat_byte(1), 1, &[]);
    let first = root.prepare_add_block(add_block_request(block_rlp.clone(), true))?;

    let overlap = root
        .prepare_add_block(add_block_request(block_rlp.clone(), false))
        .expect_err("a second prepare must not replace the active cursor");
    assert!(
        overlap
            .to_string()
            .contains("DAG_ADD_BLOCK_SESSION_ALREADY_ACTIVE")
    );
    let terminal = root
        .prepare_add_block(DagAddBlockPrepareRequest {
            expected_hash: H256::repeat_byte(0x77),
            block_rlp: composed_add_block_rlp(H256::repeat_byte(0x77), 1, &[]),
            validate_hash: true,
            save: true,
            proposed: false,
            transactions: Vec::new(),
        })
        .expect_err("a terminal second prepare must preserve the active cursor");
    assert!(
        terminal
            .to_string()
            .contains("DAG_ADD_BLOCK_SESSION_ALREADY_ACTIVE")
    );
    let malformed = root
        .prepare_add_block(DagAddBlockPrepareRequest {
            expected_hash: H256::zero(),
            block_rlp: vec![0x80],
            validate_hash: true,
            save: true,
            proposed: false,
            transactions: Vec::new(),
        })
        .expect_err("malformed second prepare must preserve the active cursor");
    assert!(
        malformed
            .to_string()
            .contains("DAG_ADD_BLOCK_SESSION_ALREADY_ACTIVE")
    );
    assert!(!root.abort_add_block(first.cursor_id + 1)?);
    assert!(root.abort_add_block(first.cursor_id)?);
    assert!(!root.abort_add_block(first.cursor_id)?);

    let second = root.prepare_add_block(add_block_request(block_rlp, false))?;
    assert_ne!(second.cursor_id, first.cursor_id);
    let stale = root
        .complete_add_block(DagAddBlockCompletion {
            cursor_id: first.cursor_id,
            account_nonce_facts: Vec::new(),
        })
        .expect_err("a stale cursor must not consume the active session");
    assert!(
        stale
            .to_string()
            .contains("DAG_ADD_BLOCK_SESSION_CURSOR_MISMATCH")
    );
    assert!(root.abort_add_block(second.cursor_id)?);
    drop(root);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn add_block_object_identity_persists_only_supplied_transactions() -> Result<()> {
    let path = unique_temp_dir("rustaxa_consensus_dag_transaction_add_block_object_identity");
    let storage = Arc::new(Storage::new(Config::new(path.clone()))?);
    let root = DagTransactionService::restore(storage.clone(), service_config())?;
    let omitted_transaction_hash = H256::repeat_byte(0xBD);
    let canonical_block_rlp = composed_add_block_rlp(
        H256::repeat_byte(1),
        1,
        std::slice::from_ref(&omitted_transaction_hash),
    );
    let canonical_hash = keccak256(&canonical_block_rlp);
    let object_hash = H256::repeat_byte(0xBE);
    let preparation = root.prepare_add_block(DagAddBlockPrepareRequest {
        expected_hash: object_hash,
        validate_hash: false,
        block_rlp: canonical_block_rlp.clone(),
        save: true,
        proposed: false,
        transactions: Vec::new(),
    })?;
    assert!(preparation.accepted);
    let report = root.complete_add_block(DagAddBlockCompletion {
        cursor_id: preparation.cursor_id,
        account_nonce_facts: Vec::new(),
    })?;
    assert_eq!(report.counters.dag_blocks, 1);
    assert!(root.dag_is_block_known(object_hash)?);
    assert!(!root.dag_is_block_known(canonical_hash)?);
    assert!(root.dag_load_block(object_hash)?.block_rlp == canonical_block_rlp);
    assert!(!root.dag_load_block(canonical_hash)?.found);
    assert_eq!(root.lock_transaction()?.sidecar.transaction_count(), 0);
    assert!(
        storage
            .transaction()
            .rlp(omitted_transaction_hash)?
            .is_none()
    );
    drop(root);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn add_block_terminal_and_save_false_paths_do_not_persist() -> Result<()> {
    let path = unique_temp_dir("rustaxa_consensus_dag_transaction_terminal");
    let storage = Arc::new(Storage::new(Config::new(path.clone()))?);
    let root = DagTransactionService::restore(storage.clone(), service_config())?;

    let missing = root.prepare_add_block(add_block_request(
        composed_add_block_rlp(H256::repeat_byte(9), 1, &[]),
        true,
    ))?;
    assert!(!missing.accepted);
    assert_eq!(missing.cursor_id, 0);
    assert_eq!(missing.missing_references, vec![H256::repeat_byte(9)]);
    assert_eq!(root.lock_dag()?.state.vertex_count(), 1);

    let transient = root.prepare_add_block(add_block_request(
        composed_add_block_rlp(H256::repeat_byte(1), 1, &[]),
        false,
    ))?;
    let report = root.complete_add_block(DagAddBlockCompletion {
        cursor_id: transient.cursor_id,
        account_nonce_facts: Vec::new(),
    })?;
    assert_eq!(report.counters.dag_blocks, 0);
    assert_eq!(root.lock_dag()?.state.vertex_count(), 2);
    drop(root);
    drop(storage);

    let storage = Arc::new(Storage::new(Config::new(path.clone()))?);
    let restored = DagTransactionService::restore(storage.clone(), service_config())?;
    assert_eq!(restored.lock_dag()?.state.vertex_count(), 1);
    drop(restored);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn concurrent_add_block_prepares_publish_exactly_one_cursor() -> Result<()> {
    let path = unique_temp_dir("rustaxa_consensus_dag_transaction_concurrent");
    let storage = Arc::new(Storage::new(Config::new(path.clone()))?);
    let root = Arc::new(DagTransactionService::restore(
        storage.clone(),
        service_config(),
    )?);
    let block_rlp = composed_add_block_rlp(H256::repeat_byte(1), 1, &[]);
    let barrier = Arc::new(Barrier::new(3));
    let mut workers = Vec::new();
    for _ in 0..2 {
        let root = root.clone();
        let block_rlp = block_rlp.clone();
        let barrier = barrier.clone();
        workers.push(std::thread::spawn(move || {
            barrier.wait();
            root.prepare_add_block(add_block_request(block_rlp, false))
        }));
    }
    barrier.wait();
    let outcomes = workers
        .into_iter()
        .map(|worker| worker.join().expect("prepare worker must not panic"))
        .collect::<Vec<_>>();
    let cursors = outcomes
        .iter()
        .filter_map(|outcome| outcome.as_ref().ok().map(|prepared| prepared.cursor_id))
        .collect::<Vec<_>>();
    assert_eq!(cursors.len(), 1);
    assert_ne!(cursors[0], 0);
    let errors = outcomes
        .iter()
        .filter_map(|outcome| outcome.as_ref().err())
        .collect::<Vec<_>>();
    assert_eq!(errors.len(), 1);
    assert!(
        errors[0]
            .to_string()
            .contains("DAG_ADD_BLOCK_SESSION_ALREADY_ACTIVE")
    );
    assert!(root.abort_add_block(cursors[0])?);
    drop(root);
    drop(storage);
    std::fs::remove_dir_all(path)?;
    Ok(())
}
