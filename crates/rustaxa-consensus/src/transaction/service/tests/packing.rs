use super::*;

fn pack_parameters() -> crate::dag::service::DagProposerPackParameters {
    crate::dag::service::DagProposerPackParameters {
        sender_rotation: 0,
        weight_limit: 63_000,
        proposal_period: 7,
        total_transaction_shards: 1,
        node_transaction_shard: 0,
        shard_period_interval: 1,
    }
}

#[test]
fn native_direct_mutations_and_proposer_pack_own_the_lock() -> Result<()> {
    let (service, temp_dir) = build_service_with_defaults(
        None,
        16,
        GasPricerConfig {
            percentile: 50,
            minimum_price: U256::one(),
            history_blocks: 0,
            is_light_node: false,
            blocks_gas_pricer: false,
        },
    )?;
    let transaction_rlp = signed_legacy_transaction_rlp(&SigningKey::from_slice(&[0x71u8; 32])?);
    let envelope = LegacyTransactionEnvelope::decode(&transaction_rlp)?;
    let sender = envelope.sender.context("signed transaction sender")?;
    {
        let mut state = service.lock()?;
        state.queue.insert(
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
    }

    let prepared = service.lock()?.prepare_proposer_pack(
        TransactionPackingOwner::DagProposer(1),
        pack_parameters(),
        21_000,
        0,
        10,
    )?;
    assert_eq!(prepared.request_estimates.len(), 1);
    assert_eq!(prepared.request_estimates[0].hash, envelope.hash);
    assert!(prepared.selected_transactions.is_empty());

    let finalized = service.lock()?.finalize_proposer_pack(
        TransactionPackingOwner::DagProposer(1),
        vec![TransactionPackingEstimate {
            hash: envelope.hash,
            gas_used: 21_000,
            last_block_number: 10,
            result_rlp: vec![0xC0],
        }],
    )?;
    assert_eq!(finalized.selected_transactions.len(), 1);
    assert_eq!(finalized.selected_transactions[0].hash, envelope.hash);
    assert!(
        !service
            .lock()?
            .abort_proposer_pack(TransactionPackingOwner::DagProposer(1))?
    );

    let cached_hash = H256::from_low_u64_be(9);
    assert!(
        service.store_gas_estimation(TransactionServiceGasEstimationResult {
            hash: cached_hash,
            proposal_period: 7,
            gas_used: 19_000,
            result_rlp: vec![0xC1],
        },)?
    );
    assert_eq!(
        service.plan_gas_estimation(TransactionServiceGasEstimationRequest {
            hash: cached_hash,
            declared_gas: 50_000,
            proposal_period: 7,
            estimate_gas_limit: 30_000,
        })?,
        TransactionServiceGasEstimationPlan::Cached {
            gas_used: 19_000,
            result_rlp: vec![0xC1],
        }
    );

    let recent_hash = H256::from_low_u64_be(10);
    service.initialize_recently_finalized(
        8,
        vec![TransactionServicePayload {
            hash: recent_hash,
            transaction_rlp: vec![0x22],
        }],
    )?;
    assert!(service.is_transaction_known(recent_hash.0)?);

    let removable_hash = H256::from_low_u64_be(11);
    {
        let mut state = service.lock()?;
        state.storage.transaction().write(removable_hash, &[0x33])?;
        state
            .sidecar
            .insert_non_finalized(removable_hash, vec![0x33])?;
    }
    assert_eq!(service.remove_non_finalized(vec![removable_hash])?, 1);
    assert_eq!(
        service.lock()?.storage.transaction().rlp(removable_hash)?,
        None
    );

    let expired_hash = H256::from_low_u64_be(12);
    service.lock()?.queue.insert(
        TransactionQueueEntry {
            hash: expired_hash,
            sender,
            nonce: U256::from(2),
            gas_price: U256::one(),
            gas: 21_000,
            data_size: 0,
            rlp: vec![0x44],
            last_block_number: 0,
        },
        false,
    )?;
    assert_eq!(service.queue_block_finalized(20)?, vec![expired_hash]);

    service.update_gas_prices(vec![U256::from(5)])?;

    let finalized_hash = H256::from_low_u64_be(13);
    service
        .lock()?
        .storage
        .transaction()
        .write_location(finalized_hash, 9, 0, false)?;
    let filtered = service.filter_non_finalized(vec![
        TransactionServiceFinalizedFilterRequest {
            input_index: 0,
            hash: H256::from_low_u64_be(14),
        },
        TransactionServiceFinalizedFilterRequest {
            input_index: 1,
            hash: finalized_hash,
        },
        TransactionServiceFinalizedFilterRequest {
            input_index: 2,
            hash: recent_hash,
        },
    ])?;
    assert_eq!(filtered.not_finalized.len(), 1);
    assert_eq!(filtered.not_finalized[0].input_index, 0);

    let recent_outcome =
        service.verify_not_finalized(vec![TransactionServiceVerifyNotFinalizedFact {
            input_index: 4,
            hash: recent_hash,
            transaction_nonce: U256::MAX,
            sender_account_nonce: U256::zero(),
        }])?;
    assert_eq!(
        recent_outcome.source,
        TM_VERIFY_NOT_FINALIZED_SOURCE_RECENT_SIDECAR
    );
    let storage_outcome =
        service.verify_not_finalized(vec![TransactionServiceVerifyNotFinalizedFact {
            input_index: 5,
            hash: finalized_hash,
            transaction_nonce: U256::one(),
            sender_account_nonce: U256::one(),
        }])?;
    assert_eq!(
        storage_outcome.source,
        TM_VERIFY_NOT_FINALIZED_SOURCE_STORAGE
    );

    let recovery_rlp = signed_legacy_transaction_rlp(&SigningKey::from_slice(&[0x73u8; 32])?);
    let recovery_envelope = LegacyTransactionEnvelope::decode(&recovery_rlp)?;
    service
        .lock()?
        .storage
        .transaction()
        .write(recovery_envelope.hash, &recovery_rlp)?;
    assert_eq!(service.recover_non_finalized()?, 1);
    assert!(
        service
            .non_finalized_transaction_views(vec![TransactionServiceTransactionViewRequest {
                input_index: 0,
                hash: recovery_envelope.hash.0,
            },])?
            .first()
            .is_some_and(|view| view.found)
    );

    std::fs::remove_dir_all(temp_dir)?;
    Ok(())
}

#[test]
fn proposer_pack_acknowledges_prepare_demotions_on_finalize() -> Result<()> {
    let (service, temp_dir) = build_service_with_defaults(
        None,
        16,
        GasPricerConfig {
            percentile: 50,
            minimum_price: U256::one(),
            history_blocks: 0,
            is_light_node: false,
            blocks_gas_pricer: false,
        },
    )?;
    let signing_key = SigningKey::from_slice(&[0x53u8; 32])?;
    let mut envelopes = Vec::new();
    {
        let mut state = service.lock()?;
        for nonce in [U256::one(), U256::from(2)] {
            let rlp = signed_legacy_transaction_rlp_with_fields(
                &signing_key,
                nonce,
                U256::from(2),
                21_000,
                U256::from(3),
            );
            let envelope = LegacyTransactionEnvelope::decode(&rlp)?;
            state.queue.insert(
                TransactionQueueEntry {
                    hash: envelope.hash,
                    sender: envelope.sender.context("signed transaction sender")?,
                    nonce: envelope.nonce,
                    gas_price: envelope.gas_price,
                    gas: envelope.gas,
                    data_size: envelope.data.len() as u64,
                    rlp,
                    last_block_number: 0,
                },
                true,
            )?;
            envelopes.push(envelope);
        }
    }
    service.store_gas_estimation(TransactionServiceGasEstimationResult {
        hash: envelopes[0].hash,
        proposal_period: 7,
        gas_used: 20_000,
        result_rlp: vec![0xC0],
    })?;

    let prepared = service.lock()?.prepare_proposer_pack(
        TransactionPackingOwner::DagProposer(1),
        pack_parameters(),
        21_000,
        0,
        44,
    )?;
    assert_eq!(prepared.request_estimates.len(), 1);
    assert_eq!(prepared.request_estimates[0].hash, envelopes[1].hash);
    assert!(!service.lock()?.queue.is_proposable(envelopes[0].hash));
    assert_eq!(service.queue_size()?, 1);

    let finalized = service.lock()?.finalize_proposer_pack(
        TransactionPackingOwner::DagProposer(1),
        vec![TransactionPackingEstimate {
            hash: envelopes[1].hash,
            gas_used: 30_000,
            last_block_number: 44,
            result_rlp: vec![0xC1],
        }],
    )?;
    assert!(!service.lock()?.queue.is_proposable(envelopes[0].hash));
    assert_eq!(finalized.selected_transactions[0].hash, envelopes[1].hash);

    std::fs::remove_dir_all(temp_dir)?;
    Ok(())
}

#[test]
fn proposer_pack_rejects_overflowing_envelope_cost_and_aborts() -> Result<()> {
    let (service, temp_dir) = build_service_with_defaults(
        None,
        16,
        GasPricerConfig {
            percentile: 50,
            minimum_price: U256::one(),
            history_blocks: 0,
            is_light_node: false,
            blocks_gas_pricer: false,
        },
    )?;
    let rlp = signed_legacy_transaction_rlp_with_fields(
        &SigningKey::from_slice(&[0x72u8; 32])?,
        U256::one(),
        U256::MAX,
        21_000,
        U256::from(3),
    );
    let envelope = LegacyTransactionEnvelope::decode(&rlp)?;
    service.lock()?.queue.insert(
        TransactionQueueEntry {
            hash: envelope.hash,
            sender: envelope.sender.context("signed transaction sender")?,
            nonce: envelope.nonce,
            gas_price: envelope.gas_price,
            gas: envelope.gas,
            data_size: envelope.data.len() as u64,
            rlp,
            last_block_number: 0,
        },
        true,
    )?;

    let error = service
        .lock()?
        .prepare_proposer_pack(
            TransactionPackingOwner::DagProposer(1),
            pack_parameters(),
            21_000,
            0,
            44,
        )
        .expect_err("overflowing envelope cost must fail packing");
    assert!(
        error
            .to_string()
            .contains("TM_RUNTIME_PACK_CANDIDATE_ENVELOPE_INSPECT_FAILED")
    );
    assert!(
        !service
            .lock()?
            .abort_proposer_pack(TransactionPackingOwner::DagProposer(1))?
    );

    std::fs::remove_dir_all(temp_dir)?;
    Ok(())
}

#[path = "packing_benchmark.rs"]
mod packing_benchmark;

#[test]
fn proposer_pack_without_effects_keeps_queue_and_order() -> Result<()> {
    let (service, temp_dir) = build_service_with_defaults(
        None,
        16,
        GasPricerConfig {
            percentile: 50,
            minimum_price: U256::one(),
            history_blocks: 0,
            is_light_node: false,
            blocks_gas_pricer: false,
        },
    )?;
    let signer = SigningKey::from_slice(&[0x55; 32])?;
    let expected = {
        let mut state = service.lock()?;
        for nonce in 0_u64..2 {
            let rlp = signed_legacy_transaction_rlp_with_fields(
                &signer,
                U256::from(nonce),
                U256::from(2),
                21_000,
                U256::from(3),
            );
            let envelope = LegacyTransactionEnvelope::decode(&rlp)?;
            state.queue.insert(
                TransactionQueueEntry {
                    hash: envelope.hash,
                    sender: envelope.sender.context("signed transaction sender")?,
                    nonce: envelope.nonce,
                    gas_price: envelope.gas_price,
                    gas: envelope.gas,
                    data_size: envelope.data.len() as u64,
                    rlp,
                    last_block_number: 0,
                },
                true,
            )?;
        }
        state.queue.ordered_transactions(2)
    };
    let cached_hash = H256::from_low_u64_be(9);
    service.store_gas_estimation(TransactionServiceGasEstimationResult {
        hash: cached_hash,
        proposal_period: 7,
        gas_used: 19_000,
        result_rlp: vec![0xC1],
    })?;
    for session in 1..=2 {
        let prepared = service.lock()?.prepare_proposer_pack(
            TransactionPackingOwner::DagProposer(session),
            pack_parameters(),
            21_000,
            200_000,
            10,
        )?;
        assert!(prepared.request_estimates.is_empty());
        assert_eq!(prepared.selected_transactions.len(), 2);
        for (selected, entry) in prepared.selected_transactions.iter().zip(&expected) {
            assert_eq!(selected.hash, entry.hash);
            assert_eq!(selected.transaction_rlp, entry.rlp);
            assert_eq!(selected.gas_used, 21_000);
        }
        assert_eq!(service.lock()?.queue.ordered_transactions(2), expected);
        assert_eq!(
            service.plan_gas_estimation(TransactionServiceGasEstimationRequest {
                hash: cached_hash,
                declared_gas: 50_000,
                proposal_period: 7,
                estimate_gas_limit: 30_000,
            })?,
            TransactionServiceGasEstimationPlan::Cached {
                gas_used: 19_000,
                result_rlp: vec![0xC1],
            }
        );
    }
    std::fs::remove_dir_all(temp_dir)?;
    Ok(())
}
