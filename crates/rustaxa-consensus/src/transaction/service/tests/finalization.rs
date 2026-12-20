use super::*;

#[test]
fn finalized_status_persists_before_native_sidecar_and_queue_publication() -> Result<()> {
    let (service, path) = build_service_with_defaults(
        Some(7),
        100,
        GasPricerConfig {
            percentile: 50,
            minimum_price: U256::one(),
            history_blocks: 0,
            is_light_node: false,
            blocks_gas_pricer: false,
        },
    )?;
    let hash = H256::from_low_u64_be(0xf1);
    let stale = H256::from_low_u64_be(0xf2);
    let retained = H256::from_low_u64_be(0xf3);
    let sender = H160::from_low_u64_be(9);
    {
        let mut state = service.lock()?;
        state.sidecar.insert_non_finalized(hash, vec![0x11])?;
        for (hash, nonce) in [
            (hash, U256::one()),
            (stale, U256::zero()),
            (retained, U256::from(2)),
        ] {
            state.queue.insert(
                TransactionQueueEntry {
                    hash,
                    sender,
                    nonce,
                    gas_price: U256::one(),
                    gas: 21_000,
                    data_size: 0,
                    rlp: vec![0x11],
                    last_block_number: 0,
                },
                true,
            )?;
        }
    }

    let nonces = vec![TransactionServiceAccountNonceFact {
        sender: sender.0,
        account_found: true,
        account_nonce: U256::from(2).to_big_endian(),
    }];
    let finalized = vec![TransactionServiceFinalizedStatusFact {
        input_index: 0,
        hash,
        tx_rlp: vec![0x11],
    }];
    {
        let state = service.lock()?;
        let update =
            state.prepare_finalized_status(100, 10, nonces.clone(), finalized.clone(), &[])?;
        assert_eq!(update.report.finalized_account_purged, vec![stale]);
        assert_eq!(state.pool_evictions, PoolEvictionCounts::default());
        assert!(state.queue.contains(hash));
        assert!(state.queue.contains(stale));
        assert!(state.sidecar.contains_non_finalized(hash));
    }

    let report = service.update_finalized_status(100, 10, nonces.clone(), finalized)?;
    assert_eq!(report.removed_non_finalized, vec![hash]);
    assert_eq!(report.queue_erased, vec![hash]);
    assert_eq!(report.finalized_account_purged, vec![stale]);
    assert_eq!(report.accepted_count, 1);
    let repeat = service.update_finalized_status(100, 10, nonces, Vec::new())?;
    assert!(repeat.finalized_account_purged.is_empty());
    let state = service.lock()?;
    assert!(state.sidecar.contains_recently_finalized(hash));
    assert!(!state.queue.contains(hash));
    assert!(!state.queue.contains(stale));
    assert!(state.queue.contains(retained));
    assert!(state.queue.is_transaction_known(hash));
    assert!(state.queue.is_transaction_known(stale));
    assert_eq!(
        state.pool_evictions,
        PoolEvictionCounts {
            overflow: 0,
            stale_nonce: 1,
        }
    );
    assert_eq!(state.sidecar.transaction_count(), 7);
    assert_eq!(
        state
            .storage
            .metadata()
            .status_field(StatusField::TrxCount as u8)?,
        7
    );
    drop(state);

    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn finalized_status_decodes_canonical_period_transactions_in_order() -> Result<()> {
    let first = signed_legacy_transaction_rlp(&SigningKey::from_slice(&[0x61; 32])?);
    let second = signed_legacy_transaction_rlp(&SigningKey::from_slice(&[0x62; 32])?);
    let period_data = period_data_with_transaction_rlps(&[first.clone(), second.clone()]);

    let facts = finalized_status_facts_from_period_data(&period_data)?;
    let transaction_list = Rlp::new(&period_data)
        .at(TRANSACTIONS_POS_IN_PERIOD_DATA)?
        .as_raw()
        .to_vec();
    let compatibility_facts = finalized_status_facts_from_transaction_list_rlp(&transaction_list)?;

    assert_eq!(
        facts,
        vec![
            TransactionServiceFinalizedStatusFact {
                input_index: 0,
                hash: keccak256(&first),
                tx_rlp: first,
            },
            TransactionServiceFinalizedStatusFact {
                input_index: 1,
                hash: keccak256(&second),
                tx_rlp: second,
            },
        ]
    );
    assert_eq!(compatibility_facts, facts);
    Ok(())
}

#[test]
fn finalized_status_rejects_malformed_period_before_count_persistence() -> Result<()> {
    let (service, path) = build_service_with_defaults(
        Some(7),
        8,
        GasPricerConfig {
            percentile: 50,
            minimum_price: U256::one(),
            history_blocks: 0,
            is_light_node: false,
            blocks_gas_pricer: false,
        },
    )?;

    let error = service
        .update_finalized_status_from_period_data(11, 10, Vec::new(), &[0xc0])
        .expect_err("malformed period data must reject before mutation");

    assert!(
        error
            .to_string()
            .contains("TM_FINALIZED_STATUS_PERIOD_DATA_TRANSACTIONS")
    );
    let state = service.lock()?;
    assert_eq!(state.sidecar.transaction_count(), 7);
    assert_eq!(
        state
            .storage
            .metadata()
            .status_field(StatusField::TrxCount as u8)?,
        7
    );
    drop(state);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn finalized_status_rejects_bad_input_index_before_count_persistence() -> Result<()> {
    let (service, path) = build_service_with_defaults(
        Some(7),
        8,
        GasPricerConfig {
            percentile: 50,
            minimum_price: U256::one(),
            history_blocks: 0,
            is_light_node: false,
            blocks_gas_pricer: false,
        },
    )?;
    let error = service
        .update_finalized_status(
            11,
            10,
            Vec::new(),
            vec![TransactionServiceFinalizedStatusFact {
                input_index: 9,
                hash: H256::from_low_u64_be(0xf2),
                tx_rlp: vec![0x12],
            }],
        )
        .expect_err("bad input index must fail before persistence");
    assert!(
        error
            .to_string()
            .contains("TM_RUNTIME_FINALIZED_STATUS_INPUT_INDEX")
    );
    let state = service.lock()?;
    assert_eq!(state.sidecar.transaction_count(), 7);
    assert_eq!(
        state
            .storage
            .metadata()
            .status_field(StatusField::TrxCount as u8)?,
        7
    );
    drop(state);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn finalized_status_discards_an_unpublished_update_without_marking_known() -> Result<()> {
    let (service, path) = build_service_with_defaults(
        Some(7),
        8,
        GasPricerConfig {
            percentile: 50,
            minimum_price: U256::one(),
            history_blocks: 0,
            is_light_node: false,
            blocks_gas_pricer: false,
        },
    )?;
    let hash = H256::from_low_u64_be(0x51);
    let fact = TransactionServiceFinalizedStatusFact {
        input_index: 0,
        hash,
        tx_rlp: vec![0x51],
    };
    {
        let state = service.lock()?;
        drop(state.prepare_finalized_status(11, 10, vec![], vec![fact.clone()], &[])?);
        assert!(!state.queue.is_transaction_known(hash));
        assert!(!state.sidecar.contains_recently_finalized(hash));
        assert_eq!(state.sidecar.transaction_count(), 7);
    }
    let report = service.update_finalized_status(11, 10, vec![], vec![fact])?;
    assert!(report.queue_erased.is_empty());
    let state = service.lock()?;
    assert!(state.queue.is_transaction_known(hash));
    assert!(state.sidecar.contains_recently_finalized(hash));
    assert_eq!(state.sidecar.transaction_count(), 8);
    drop(state);
    std::fs::remove_dir_all(path)?;
    Ok(())
}
