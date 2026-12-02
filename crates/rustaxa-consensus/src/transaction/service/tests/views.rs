use super::*;

fn transaction_service_view_request(
    input_index: u64,
    hash: u64,
) -> TransactionServiceTransactionViewRequest {
    TransactionServiceTransactionViewRequest {
        input_index,
        hash: H256::from_low_u64_be(hash).0,
    }
}

#[test]
fn runtime_lookup_transaction_views_enforces_source_precedence_and_bounds() -> Result<()> {
    let temp_dir =
        unique_temp_dir("rustaxa_consensus_transaction_service_lookup_transaction_views");
    let storage = Arc::new(Storage::new(Config::new(temp_dir.clone()))?);
    let service = TransactionService::restore(
        storage,
        TransactionServiceConfig {
            queue_max_size: 16,
            gas_pricer_config: GasPricerConfig {
                percentile: 50,
                minimum_price: ethereum_types::U256::one(),
                history_blocks: 0,
                is_light_node: false,
                blocks_gas_pricer: false,
            },
            proposal_dag_gas_limit: 1_000_000,
        },
    )?;

    let mut runtime = service.lock()?;
    runtime
        .queue
        .insert(
            crate::transaction::queue::TransactionQueueEntry {
                hash: ethereum_types::H256::from_low_u64_be(1),
                sender: ethereum_types::H160::from_low_u64_be(11),
                nonce: U256::zero(),
                gas_price: U256::from(2_u64),
                gas: 21_000,
                data_size: 0,
                rlp: vec![0xAA, 0xBB, 0xCC],
                last_block_number: 0,
            },
            true,
        )
        .expect("queue insert should seed queue source");

    runtime
        .sidecar
        .insert_non_finalized(ethereum_types::H256::from_low_u64_be(2), vec![0x22])
        .expect("sidecar insert should seed non-finalized source");
    runtime
        .sidecar
        .insert_recently_finalized(7, ethereum_types::H256::from_low_u64_be(3), vec![0x33])
        .expect("sidecar insertion should seed recently-finalized source");
    runtime
        .storage
        .transaction()
        .write(ethereum_types::H256::from_low_u64_be(4), &[0x44])
        .expect("storage write should seed pending source");
    runtime
        .storage
        .transaction()
        .write_location(ethereum_types::H256::from_low_u64_be(5), 9, 0, false)
        .expect("storage location should seed excluded request");

    let period_data = period_data_with_transaction_rlps(&[vec![0x55]]);
    runtime
        .storage
        .period()
        .write(9, &period_data)
        .expect("period source should persist finalized tx");

    drop(runtime);
    let plan = service.transaction_views(
        vec![
            transaction_service_view_request(1, 1),
            transaction_service_view_request(2, 2),
            transaction_service_view_request(3, 3),
            transaction_service_view_request(4, 4),
            transaction_service_view_request(5, 5),
            transaction_service_view_request(6, 6),
        ],
        4,
    )?;

    assert_eq!(plan.requested_count, 4);
    assert!(!plan.complete);
    assert_eq!(plan.views.len(), 4);
    assert_eq!(plan.views[0].source, TM_TRANSACTION_VIEW_SOURCE_QUEUE);
    assert!(plan.views[0].found);
    assert_eq!(plan.views[0].tx_rlp, vec![0xAA, 0xBB, 0xCC]);
    assert_eq!(
        plan.views[1].source,
        TM_TRANSACTION_VIEW_SOURCE_NON_FINALIZED_SIDECAR
    );
    assert!(plan.views[1].found);
    assert_eq!(plan.views[1].tx_rlp, vec![0x22]);
    assert_eq!(
        plan.views[2].source,
        TM_TRANSACTION_VIEW_SOURCE_RECENTLY_FINALIZED_SIDECAR
    );
    assert!(plan.views[2].found);
    assert_eq!(
        plan.views[3].source,
        TM_TRANSACTION_VIEW_SOURCE_STORAGE_PENDING
    );
    assert!(plan.views[3].found);

    std::fs::remove_dir_all(temp_dir)?;
    Ok(())
}

#[test]
fn runtime_lookup_proposal_transaction_views_marks_old_finalized_transactions() -> Result<()> {
    let temp_dir = unique_temp_dir(
        "rustaxa_consensus_transaction_service_lookup_proposal_transaction_old_finalized",
    );
    let storage = Arc::new(Storage::new(Config::new(temp_dir.clone()))?);
    let service = TransactionService::restore(
        storage,
        TransactionServiceConfig {
            queue_max_size: 16,
            gas_pricer_config: GasPricerConfig {
                percentile: 50,
                minimum_price: ethereum_types::U256::one(),
                history_blocks: 0,
                is_light_node: false,
                blocks_gas_pricer: false,
            },
            proposal_dag_gas_limit: 1_000_000,
        },
    )?;

    let runtime = service.lock()?;
    let signing_key = SigningKey::from_slice(&[0x33u8; 32])?;
    let transaction_rlp = signed_legacy_transaction_rlp(&signing_key);
    let transaction_hash = keccak256(&transaction_rlp);
    let envelope = LegacyTransactionEnvelope::decode(&transaction_rlp)
        .expect("proposal test transaction should decode");
    runtime
        .storage
        .transaction()
        .write_location(transaction_hash, 1, 0, false)
        .expect("proposal storage location should persist");

    let period_data = period_data_with_transaction_rlps(std::slice::from_ref(&transaction_rlp));
    runtime
        .storage
        .period()
        .write(1, &period_data)
        .expect("proposal period data should persist");

    drop(runtime);
    let plan = service.proposal_transaction_views(
        1,
        vec![TransactionServiceTransactionViewRequest {
            input_index: 10,
            hash: transaction_hash.to_fixed_bytes(),
        }],
        vec![TransactionServiceAccountNonceFact {
            sender: envelope
                .sender
                .expect("proposal test should expose sender")
                .0,
            account_found: true,
            account_nonce: (envelope.nonce + U256::from(1u64)).to_big_endian(),
        }],
        0,
    )?;

    assert_eq!(plan.requested_count, 1);
    assert!(plan.complete);
    assert_eq!(plan.views.len(), 1);
    assert!(!plan.views[0].found);
    assert!(plan.views[0].old_finalized);
    assert_eq!(
        plan.views[0].source,
        TM_TRANSACTION_VIEW_SOURCE_STORAGE_FINALIZED_REGULAR
    );
    assert!(plan.views[0].tx_rlp.is_empty());

    let permissive_plan = service.proposal_transaction_views(
        1,
        vec![TransactionServiceTransactionViewRequest {
            input_index: 10,
            hash: transaction_hash.to_fixed_bytes(),
        }],
        vec![],
        0,
    )?;
    assert!(permissive_plan.views[0].found);

    let runtime = service.lock()?;
    let strict_error = runtime
        .lookup_proposal_transaction_views_requiring_account_nonce_facts(
            1,
            vec![TransactionServiceTransactionViewRequest {
                input_index: 10,
                hash: transaction_hash.to_fixed_bytes(),
            }],
            vec![],
            0,
        )
        .err();
    assert!(
        strict_error
            .expect("missing finalized nonce fact should be reported")
            .to_string()
            .contains("TM_PROPOSAL_FINALIZED_ACCOUNT_NONCE_FACT_MISSING")
    );

    std::fs::remove_dir_all(temp_dir)?;
    Ok(())
}

#[test]
fn runtime_lookup_proposal_transaction_views_validates_stored_transaction_hash() -> Result<()> {
    let temp_dir =
        unique_temp_dir("rustaxa_consensus_transaction_service_lookup_proposal_transaction_hash");
    let storage = Arc::new(Storage::new(Config::new(temp_dir.clone()))?);
    let service = TransactionService::restore(
        storage,
        TransactionServiceConfig {
            queue_max_size: 16,
            gas_pricer_config: GasPricerConfig {
                percentile: 50,
                minimum_price: ethereum_types::U256::one(),
                history_blocks: 0,
                is_light_node: false,
                blocks_gas_pricer: false,
            },
            proposal_dag_gas_limit: 1_000_000,
        },
    )?;
    let runtime = service.lock()?;
    let corrupt_hash = H256::from_low_u64_be(8);
    let mismatched_transaction_rlp =
        signed_legacy_transaction_rlp(&SigningKey::from_slice(&[0x44u8; 32])?);

    runtime
        .storage
        .transaction()
        .write_location(corrupt_hash, 2, 0, false)
        .expect("proposal storage location should persist");
    let period_data = period_data_with_transaction_rlps(&[mismatched_transaction_rlp]);
    runtime
        .storage
        .period()
        .write(2, &period_data)
        .expect("proposal period data should persist");

    let err = runtime
        .lookup_proposal_transaction_views_with_account_nonce_facts(
            2,
            vec![TransactionServiceTransactionViewRequest {
                input_index: 1,
                hash: corrupt_hash.to_fixed_bytes(),
            }],
            vec![],
            0,
        )
        .err();

    assert!(
        err.expect("hash mismatch should be rejected")
            .to_string()
            .contains("TM_PROPOSAL_TRANSACTION_HASH_MISMATCH")
    );

    std::fs::remove_dir_all(temp_dir)?;
    Ok(())
}
