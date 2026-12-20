use super::*;

#[cfg(feature = "production_integration_test")]
#[test]
fn read_only_recovery_preserves_stale_rows_and_transaction_count() -> Result<()> {
    let (service, _path) = build_service_with_defaults(
        Some(3),
        16,
        GasPricerConfig {
            percentile: 50,
            minimum_price: U256::one(),
            history_blocks: 0,
            is_light_node: false,
            blocks_gas_pricer: false,
        },
    )?;
    let storage = Arc::clone(&service.lock()?.storage);
    let raw = signed_legacy_transaction_rlp(&SigningKey::from_slice(&[0x43; 32])?);
    let hash = LegacyTransactionEnvelope::decode(&raw)?.hash;
    let stale = H256::repeat_byte(0xff);
    storage.transaction().write(hash, &raw)?;
    storage.transaction().write(stale, &[0xff])?;
    storage.transaction().write_location(stale, 9, 0, false)?;
    let before = storage.integration_database_image()?;
    assert_eq!(service.recover_non_finalized_read_only()?, 1);
    let state = service.lock()?;
    assert!(state.sidecar.contains_non_finalized(hash));
    assert!(!state.sidecar.contains_non_finalized(stale));
    assert_eq!(state.sidecar.transaction_count(), 3);
    assert_eq!(storage.integration_database_image()?, before);
    Ok(())
}

#[cfg(feature = "production_integration_test")]
#[test]
fn read_only_recovery_does_not_publish_a_valid_prefix_on_error() -> Result<()> {
    let (service, _path) = build_service_with_defaults(
        Some(3),
        16,
        GasPricerConfig {
            percentile: 50,
            minimum_price: U256::one(),
            history_blocks: 0,
            is_light_node: false,
            blocks_gas_pricer: false,
        },
    )?;
    let storage = Arc::clone(&service.lock()?.storage);
    let prior = signed_legacy_transaction_rlp(&SigningKey::from_slice(&[0x44; 32])?);
    let prior_hash = LegacyTransactionEnvelope::decode(&prior)?.hash;
    service
        .lock()?
        .sidecar
        .insert_non_finalized(prior_hash, prior)?;
    let valid = signed_legacy_transaction_rlp(&SigningKey::from_slice(&[0x43; 32])?);
    let valid_hash = LegacyTransactionEnvelope::decode(&valid)?.hash;
    let bad = H256::repeat_byte(0xff);
    assert!(valid_hash < bad);
    storage.transaction().write(valid_hash, &valid)?;
    storage.transaction().write(bad, &[0xff])?;
    let before = storage.integration_database_image()?;
    let error = service
        .recover_non_finalized_read_only()
        .expect_err("malformed pending entry");
    assert!(
        error
            .to_string()
            .contains("TM_NONFINALIZED_RECOVERY_ENVELOPE_INSPECT")
    );
    let state = service.lock()?;
    assert!(state.sidecar.contains_non_finalized(prior_hash));
    assert!(!state.sidecar.contains_non_finalized(valid_hash));
    assert_eq!(state.sidecar.non_finalized_size(), 1);
    assert_eq!(state.sidecar.transaction_count(), 3);
    assert_eq!(storage.integration_database_image()?, before);
    Ok(())
}

#[test]
fn save_dag_transactions_commits_before_publishing_queue_and_sidecar() -> Result<()> {
    let (service, temp_dir) = build_service_with_defaults(
        Some(7),
        16,
        GasPricerConfig {
            percentile: 50,
            minimum_price: U256::one(),
            history_blocks: 10,
            is_light_node: false,
            blocks_gas_pricer: false,
        },
    )?;
    let hash = H256::repeat_byte(0x31);
    let transaction_rlp = vec![0xC1, 0x80];
    {
        let mut runtime = service.lock()?;
        runtime.queue.insert(
            TransactionQueueEntry {
                hash,
                sender: H160::repeat_byte(0x22),
                nonce: U256::from(5),
                gas_price: U256::from(2),
                gas: 21_000,
                data_size: 0,
                rlp: transaction_rlp.clone(),
                last_block_number: 0,
            },
            true,
        )?;
    }

    let outcome = service.save_dag_transactions(vec![DagTransactionSaveInput {
        input_index: 0,
        hash,
        transaction_rlp: transaction_rlp.clone(),
        transaction_nonce: U256::from(5),
        sender_account_nonce: U256::from(4),
    }])?;

    assert_eq!(outcome.accepted.len(), 1);
    assert_eq!(outcome.accepted[0].hash, hash);
    assert!(outcome.accepted[0].erased_from_queue);
    {
        let runtime = service.lock()?;
        assert!(!runtime.queue.contains(hash));
        assert!(runtime.sidecar.contains_non_finalized(hash));
        assert_eq!(runtime.sidecar.transaction_count(), 8);
        assert_eq!(
            runtime.storage.transaction().rlp(hash)?,
            Some(transaction_rlp)
        );
        assert_eq!(
            runtime
                .storage
                .metadata()
                .status_field(StatusField::TrxCount as u8)?,
            8
        );
    }

    drop(service);
    std::fs::remove_dir_all(temp_dir)?;
    Ok(())
}

#[test]
fn save_dag_transactions_commit_failure_publishes_nothing() -> Result<()> {
    let (service, temp_dir) = build_service_with_defaults(
        Some(7),
        16,
        GasPricerConfig {
            percentile: 50,
            minimum_price: U256::one(),
            history_blocks: 10,
            is_light_node: false,
            blocks_gas_pricer: false,
        },
    )?;
    let hash = H256::repeat_byte(0x32);
    let transaction_rlp = vec![0xC1, 0x80];
    {
        let mut runtime = service.lock()?;
        runtime.queue.insert(
            TransactionQueueEntry {
                hash,
                sender: H160::repeat_byte(0x23),
                nonce: U256::from(5),
                gas_price: U256::from(2),
                gas: 21_000,
                data_size: 0,
                rlp: transaction_rlp.clone(),
                last_block_number: 0,
            },
            true,
        )?;
    }

    let error = service
        .save_dag_transactions_with_committer(
            vec![DagTransactionSaveInput {
                input_index: 0,
                hash,
                transaction_rlp,
                transaction_nonce: U256::from(5),
                sender_account_nonce: U256::from(4),
            }],
            |_storage, _batch| Err(anyhow!("injected commit failure")),
        )
        .expect_err("injected commit failure must be returned");
    assert!(format!("{error:#}").contains("TM_DAG_TX_BATCH_COMMIT"));

    {
        let runtime = service.lock()?;
        assert!(runtime.queue.contains(hash));
        assert!(!runtime.sidecar.contains_non_finalized(hash));
        assert_eq!(runtime.sidecar.transaction_count(), 7);
        assert_eq!(runtime.storage.transaction().rlp(hash)?, None);
        assert_eq!(
            runtime
                .storage
                .metadata()
                .status_field(StatusField::TrxCount as u8)?,
            7
        );
    }

    drop(service);
    std::fs::remove_dir_all(temp_dir)?;
    Ok(())
}

#[test]
fn save_dag_transactions_erases_only_accepted_queued_hashes() -> Result<()> {
    let (service, temp_dir) = build_service_with_defaults(
        Some(7),
        16,
        GasPricerConfig {
            percentile: 50,
            minimum_price: U256::one(),
            history_blocks: 10,
            is_light_node: false,
            blocks_gas_pricer: false,
        },
    )?;
    let queued = H256::repeat_byte(0x31);
    let untouched = H256::repeat_byte(0x32);
    let absent = H256::repeat_byte(0x33);
    let filtered = H256::repeat_byte(0x34);
    let payload = vec![0xC1, 0x80];
    {
        let mut runtime = service.lock()?;
        for (hash, nonce) in [(queued, 5), (untouched, 6), (filtered, 7)] {
            runtime.queue.insert(
                TransactionQueueEntry {
                    hash,
                    sender: H160::repeat_byte(0x22),
                    nonce: U256::from(nonce),
                    gas_price: U256::from(2),
                    gas: 21_000,
                    data_size: 0,
                    rlp: payload.clone(),
                    last_block_number: 0,
                },
                true,
            )?;
        }
        runtime
            .sidecar
            .insert_non_finalized(filtered, payload.clone())?;
    }
    let facts = [queued, absent, queued, filtered]
        .into_iter()
        .enumerate()
        .map(|(index, hash)| DagTransactionSaveInput {
            input_index: index as u64,
            hash,
            transaction_rlp: payload.clone(),
            transaction_nonce: U256::from(5),
            sender_account_nonce: U256::from(4),
        })
        .collect();
    let outcome = service.save_dag_transactions(facts)?;
    assert_eq!(
        outcome.accepted,
        vec![
            DagTransactionSaveAccepted {
                hash: queued,
                erased_from_queue: true,
            },
            DagTransactionSaveAccepted {
                hash: absent,
                erased_from_queue: false,
            },
        ]
    );
    {
        let runtime = service.lock()?;
        assert!(!runtime.queue.contains(queued));
        assert!(runtime.queue.is_transaction_known(queued));
        assert!(runtime.queue.contains(untouched));
        assert!(runtime.queue.contains(filtered));
        assert!(!runtime.queue.contains(absent));
        assert!(runtime.sidecar.contains_non_finalized(queued));
        assert!(runtime.sidecar.contains_non_finalized(absent));
        assert!(runtime.sidecar.contains_non_finalized(filtered));
        assert!(!runtime.sidecar.contains_non_finalized(untouched));
        assert_eq!(runtime.sidecar.transaction_count(), 9);
        assert_eq!(
            runtime.storage.transaction().rlp(queued)?,
            Some(payload.clone())
        );
        assert_eq!(runtime.storage.transaction().rlp(absent)?, Some(payload));
    }
    drop(service);
    std::fs::remove_dir_all(temp_dir)?;
    Ok(())
}
